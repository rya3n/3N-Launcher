// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Aris — https://github.com/arisqz/PS5-GameLauncher

// The "game hub" content shown under the carousel (and in the stand-alone hub
// view): logo, description, Play / options buttons and activity cards.

import { h, sleep, escapeHtml, fmtPlaytime, timeAgo, fmtDate, fmtBytes } from '../util.js';
import { icon } from '../icons.js';
import { api, artUrl, state, on, playtimeOf, lastActive, sourceName, gamesIn, sortGames, findGame, downloadFor, isInstalled, isCloudRunning } from '../state.js';
import { FocusList } from './overlay.js';
import { mouseActive } from '../input.js';
import { launchGame, gameOptions, isRunning } from './gameactions.js';
import { addGameFolder, addGameFiles, showGameLocation } from './filebrowser.js';
import { screenshotViewer, infoDialog, optionsMenu } from './dialogs.js';
import { tileArt, youtubeMark, discordMark } from './tiles.js';
import { discordWeb, webInCall, discordWebCmd } from '../discord.js';
import { preparePicture } from './pictures.js';
import { sliderHtml, setSlider, dragSlider } from './slider.js';
import { sys, mediaCommand, mediaPosition, seekLocal, selectSession, appName, fmtTime } from '../system.js';
import { t, language } from '../i18n.js';
import { ACTIVE, statusText, progressOf, sizeLine, startUpdate, startInstall, pulsing, downloadButtonMeta, primaryDownloadMeta, openDownloadMenu, storeMeta } from './downloads.js';
import { ExploreHub } from './explore.js';
import { hasAchievements, cachedAchievements, achievementsFor, trophyBoxHtml, trophyCardHtml, openAchievements } from './achievements.js';
import { CLOUD_APPS, cloudLogoEl, launchCloudApp, continueCloudApp, cloudAppOptions } from './cloudapps.js';

const STEAM_LANG = { de: 'german', fr: 'french', es: 'spanish', pt: 'brazilian', ru: 'russian', vi: 'vietnamese', zh: 'schinese' };
const storeLang = () => STEAM_LANG[language()] || 'english';
const reqCache = new Map();
const reqInFlight = new Map();
const REQ_CACHE_MAX = 200;
const REQ_NEG_TTL_MS = 60_000;
export const normReqTitle = (s) =>
  String(s || '')
    .toLowerCase()
    .replace(/[™®©]/g, '')
    .replace(/[^\p{L}\p{N}]+/gu, ' ')
    .trim();

export function _resetReqCache() {
  reqCache.clear();
  reqInFlight.clear();
}

export function reqCacheKey(g) {
  return `${language() || 'en'}|${g.source || ''}|${g.steamAppId || ''}|${g.epicSlug || ''}|${g.store3nSlug || ''}|${g.storeId || ''}|${g.id || ''}`;
}

function canLoadRequirements(g) {
  return !!(g && (g.steamAppId || g.source === 'epic' || g.source === 'store3n'));
}

function readReqCache(key) {
  const entry = reqCache.get(key);
  if (!entry) return { hit: false, value: null };
  if (entry.exp <= Date.now()) {
    reqCache.delete(key);
    return { hit: false, value: null };
  }
  return { hit: true, value: entry.value };
}

function writeReqCache(key, value) {
  reqCache.delete(key);
  reqCache.set(key, { value, exp: value ? Infinity : Date.now() + REQ_NEG_TTL_MS });
  while (reqCache.size > REQ_CACHE_MAX) {
    const oldest = reqCache.keys().next().value;
    reqCache.delete(oldest);
  }
}

function peekRequirements(g) {
  const entry = readReqCache(reqCacheKey(g));
  return entry.hit ? entry.value : undefined;
}

export function pickReq(d) {
  if (!d || (!d.minimum && !d.recommended)) return null;
  const minimum = String(d.minimum || '').trim();
  const recommended = String(d.recommended || '').trim();
  return minimum || recommended ? { minimum, recommended } : null;
}

export async function fetchRequirements(g) {
  const key = reqCacheKey(g);
  const cached = readReqCache(key);
  if (cached.hit) return cached.value;
  if (reqInFlight.has(key)) return reqInFlight.get(key);
  const job = (async () => {
    const lang = storeLang();
    let res = null;
    if (g.source === 'store3n') {
      const slug = g.store3nSlug || String(g.id || '').replace(/^store3n-/, '');
      res = pickReq(await api.store3nProduct(slug, g.storeId || '', lang).catch(() => null));
    } else if (g.source === 'epic') {
      if (g.epicSlug || g.storeId) {
        res = pickReq(await api.epicstoreProduct(g.epicSlug || '', g.storeId || '', lang).catch(() => null));
      }
      if (!res && g.steamAppId) {
        res = pickReq(await api.storeApp(String(g.steamAppId), lang).catch(() => null));
      }
      if (!res && g.name) {
        const want = normReqTitle(g.name);
        if (want) {
          const er = await api.epicstoreSearch(g.name, lang).catch(() => null);
          const match = ((er && er.items) || []).find((x) => normReqTitle(x.name) === want);
          if (match) {
            res = pickReq(await api.epicstoreProduct(match.slug || '', match.appid || '', lang).catch(() => null));
          }
        }
      }
      if (!res && g.name) {
        const want = normReqTitle(g.name);
        if (want) {
          const sr = await api.searchSteam(g.name).catch(() => null);
          const match = (Array.isArray(sr) ? sr : []).find((x) => normReqTitle(x.name) === want);
          if (match && match.appid) {
            res = pickReq(await api.storeApp(String(match.appid), lang).catch(() => null));
          }
        }
      }
    } else if (g.steamAppId) {
      res = pickReq(await api.storeApp(String(g.steamAppId), lang).catch(() => null));
    }
    writeReqCache(key, res);
    return res;
  })().finally(() => {
    reqInFlight.delete(key);
  });
  reqInFlight.set(key, job);
  return job;
}

export function formatReqLine(line) {
  const idx = line.indexOf(':');
  if (idx > 0 && idx < 28) {
    return `<strong>${escapeHtml(line.slice(0, idx + 1))}</strong> ${escapeHtml(line.slice(idx + 1).trim())}`;
  }
  return escapeHtml(line);
}

export function reqHtml(s) {
  return String(s || '')
    .split('\n')
    .map((raw) => {
      const line = raw.trim();
      if (!line) return '';
      if (line.startsWith('# ')) return `<h3>${escapeHtml(t(line.slice(2).trim()))}</h3>`;
      return `<p>${formatReqLine(line)}</p>`;
    })
    .join('');
}

export function reqPreviewHtml(req) {
  const extract = (src) =>
    String(src || '')
      .split('\n')
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith('# '))
      .slice(0, 5);
  let lines = extract(req && req.minimum);
  if (!lines.length) lines = extract(req && req.recommended);
  return lines.map((l) => `<div class="req-line">${formatReqLine(l)}</div>`).join('');
}

/*
 * Game logos are decoded before they go on screen. A picture the page shows
 * for the first time is otherwise decoded while the frame that shows it waits
 * (traced: a 1280 × 720 logo held a frame for 300 ms), which is a hitch when
 * moving through the games fast. Decoded ones are remembered; the next games'
 * logos are decoded ahead while nothing else happens (warmLogos).
 */
// Decoded into an ImageBitmap at the size it's shown (off the main thread) and
// drawn into a canvas: an <img>, even decoded beforehand, is decoded again by
// the compositor the first time it's drawn, and the frame waits for that.
const decodedLogos = new Map(); // url → Promise<ImageBitmap | null>

function decodeLogo(url) {
  let p = decodedLogos.get(url);
  if (p) {
    // Reusing a logo moves it to the back of the eviction queue.
    decodedLogos.delete(url);
    decodedLogos.set(url, p);
  } else {
    const attempt = (src) => {
      const img = new Image();
      img.src = src;
      return img.decode().then(() => {
        // Never larger than the logo's box (64 × 22rem) at up to twice its pixels.
        const k = Math.min(1, 1000 / img.naturalWidth, 360 / img.naturalHeight);
        return createImageBitmap(img, {
          resizeWidth: Math.max(1, Math.round(img.naturalWidth * k)),
          resizeHeight: Math.max(1, Math.round(img.naturalHeight * k)),
          resizeQuality: 'high',
        });
      });
    };
    // Pass tile: true so the worker returns CPU-backed resized pixels instead
    // of a worker OffscreenCanvas GPU texture that goes blank once the idle
    // worker terminates (#66).
    p = preparePicture(url, { contain: [1000, 360], tile: true }).then((ready) => {
      if (ready) return ready.bmp;
      return attempt(url).catch(() => {
        const alt = window.appFallbackUrl ? window.appFallbackUrl(url) : null;
        return alt ? attempt(alt).catch(() => null) : null;
      });
    });
    p.then((bmp) => {
      if (!bmp && decodedLogos.get(url) === p) decodedLogos.delete(url);
    });
    decodedLogos.set(url, p);
    // Room for the default Home row and a few recent game pages.
    if (decodedLogos.size > 16) {
      const old = decodedLogos.keys().next().value;
      decodedLogos.get(old).then((b) => b && b.close());
      decodedLogos.delete(old);
    }
  }
  return p;
}

on('sleep', (asleep) => {
  if (!asleep) return;
  // Keep only the 6 most recent logos while gaming; close the rest to free VRAM/RAM.
  while (decodedLogos.size > 6) {
    const old = decodedLogos.keys().next().value;
    decodedLogos.get(old).then((b) => b && b.close());
    decodedLogos.delete(old);
  }
});

/** The logo as an element: shown once decoded (the name in its place if it can't be). */
function logoImage(url, name, retried = false) {
  const wrap = h('div', { class: 'hub-logo-slot' });
  decodeLogo(url).then((bmp) => {
    if (!wrap.isConnected) return;
    if (bmp && (!bmp.width || !bmp.height)) {
      // Closed by cache eviction before this render painted it; decode once more.
      if (!retried) {
        wrap.replaceWith(logoImage(url, name, true));
        return;
      }
      bmp = null;
    }
    let el;
    try {
      if (!bmp) throw new Error('missing');
      el = h('canvas', { class: 'hub-logo', title: name });
      el.width = bmp.width;
      el.height = bmp.height;
      const ctx = el.getContext('2d', { willReadFrequently: true });
      if (!ctx || ctx.isContextLost?.()) throw new Error('lost');
      ctx.drawImage(bmp, 0, 0);
      el.addEventListener(
        'contextlost',
        () => {
          if (el.isConnected) el.replaceWith(logoImage(url, name, true));
        },
        { once: true }
      );
    } catch {
      el = h('div', { class: 'hub-title', text: name });
    }
    wrap.replaceWith(el);
  });
  return wrap;
}

/** Decode these logos in idle time, so selecting their games shows them at once. */
let warmGeneration = 0;
export function warmLogos(urls) {
  const generation = ++warmGeneration;
  const todo = urls.filter(Boolean).slice(0, 12).filter((u) => !decodedLogos.has(u));
  const next = () => {
    if (state.asleep || generation !== warmGeneration) return;
    const u = todo.shift();
    if (!u) return;
    decodeLogo(u).finally(() => (window.requestIdleCallback || setTimeout)(next));
  };
  (window.requestIdleCallback || setTimeout)(next);
}

export class HubPanel {
  /**
   * @param {{ onFocusRequest(zone:string, index:number):void, openView(name:string):void }} host
   */
  constructor(host) {
    this.host = host;
    this.item = null;
    this.main = h('div', { class: 'hub-main' });
    this.cardsTrack = h('div', { class: 'hub-cards-track' });
    this.cards = h('div', { class: 'hub-cards' }, this.cardsTrack);
    // Explore's widgets (home only: hosts that can focus them pass onWidgetFocus).
    this.explore = host.onWidgetFocus
      ? new ExploreHub({
          openView: (name, params) => host.openView(name, params),
          focusGame: (id) => host.focusGame(id),
          openQuick: (id, tab) => host.openQuick(id, tab),
          onFocusRequest: (i, how) => host.onWidgetFocus(i, how),
        })
      : null;
    this.el = h('div', { class: 'hub' }, this.main, this.cards, this.explore ? this.explore.el : null);
    this.actions = new FocusList([]);
    this.cardNav = new FocusList([], { onChange: (el) => this.scrollCards(el) });
    this.actionDefs = [];
    this.cardDefs = [];
    // A Steam update starting, moving on or finishing for the game shown.
    on('downloads', () => !state.asleep && this.el.closest('.view.active') && this.onDownloads());
    // Achievements unlocked while the game ran: shown again.
    on('achievements', (e) => {
      if (state.asleep || !this.el.closest('.view.active')) return;
      const g = this.item && this.item.type === 'game' ? this.item.game : null;
      if (g && (!e || !e.appId || String(g.steamAppId) === String(e.appId) || `game:${g.id}` === String(e.appId))) this.loadTrophies(g);
    });
  }

  onDownloads() {
    if (!this.item || this.item.type !== 'game') return;
    const g = findGame(this.item.game.id) || this.item.game;
    const d = downloadFor(g);
    const mode = d ? (ACTIVE.has(d.status) ? 'active' : 'update') : isInstalled(g) ? 'play' : 'download';
    const dlStatus = d ? d.status : null;
    if (mode !== this.dlMode || dlStatus !== this.dlStatus) {
      // Update ↔ Play ↔ Paused ↔ Downloading: rebuild the buttons (focus stays on the same one).
      this.setItem({ ...this.item, game: g }, { animate: false });
      this.host.onDownloadsChanged && this.host.onDownloadsChanged();
      return;
    }
    this.paintDownload(d);
  }

  /** The progress strip under the buttons (PS5 layout: status left, sizes/time right). */
  paintDownload(d) {
    const el = this.main.querySelector('.hub-dl');
    if (!el) return;
    const active = !!d && ACTIVE.has(d.status);
    const paused = active && (d.status === 'paused' || d.status === 'queued');
    el.classList.toggle('show', !!d);
    el.classList.toggle('paused', paused);
    if (!d) return;
    el.querySelector('.hdl-state').textContent = statusText(d);
    const infoText = active && d.total ? sizeLine(d) : !active && d.total ? t('{size} to download', { size: fmtBytes(d.total) }) : '';
    el.querySelector('.hdl-info').textContent = infoText;
    el.querySelector('.hdl-bar').style.display = active ? '' : 'none';
    el.querySelector('.hdl-bar').classList.toggle('pulse', pulsing(d));
    el.querySelector('.hdl-bar i').style.width = `${Math.max(1, progressOf(d) * 100)}%`;
    el.classList.toggle('error', d.status === 'error');
  }

  /** item: { type: 'game'|'library'|'explore'|'add', game? } */
  setItem(item, { animate = true } = {}) {
    clearTimeout(this.reqTimer);
    this.reqTimer = 0;
    const sameItem = !!(this.item && item && this.item.key && this.item.key === item.key);
    this.item = item;
    const keepAction = this.actions.index;
    this.main.innerHTML = '';
    this.cardsTrack.innerHTML = '';
    if (!item) {
      this.el.classList.remove('explore-on');
      return;
    }
    if (item.type === 'game') this.buildGame(item.game);
    else if (item.type === 'library') this.buildLibrary();
    else if (item.type === 'store') this.buildStore();
    else if (item.type === 'epicstore') this.buildEpicStore();
    else if (item.type === 'store3n') this.buildStore3n();
    else if (item.type === 'xcloud') this.buildCloudApp('xcloud');
    else if (item.type === 'geforcenow') this.buildCloudApp('geforcenow');
    else if (item.type === 'explore') this.buildExplore(animate);
    else if (item.type === 'youtube') this.buildYouTube();
    else if (item.type === 'discord') this.buildDiscord();
    else if (item.type === 'media-empty') this.buildMediaEmpty();
    else if (item.type === 'nowplaying') this.buildNowPlaying();
    else this.buildWelcome();

    this.el.classList.toggle('explore-on', item.type === 'explore');
    // All animated children are new. No layout read is needed to restart them.
    this.main.classList.toggle('enter', animate);
    this.renderActions(keepAction);
    this.renderCards(sameItem);
  }

  /* ---------------------------------------------------------------- */

  buildGame(g) {
    const logo = artUrl(g, 'logo');
    const desc = g.meta?.description || g.epicMeta?.description || '';
    const running = isRunning(g);
    const titleEl = logo ? logoImage(logo, g.name) : h('div', { class: 'hub-title', text: g.name });
    const pt = playtimeOf(g);
    const dlMeta = downloadButtonMeta(g);
    const ownedPill = !isInstalled(g) && dlMeta.copies.length
      ? h('div', {
          class: 'pill pill-stores',
          html: dlMeta.copies.map((c) => {
            const sm = storeMeta(c.source);
            return `${icon(sm.icon)}<span>${escapeHtml(sm.label)}</span>`;
          }).join('<span class="pill-sep">·</span>'),
        })
      : null;
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, titleEl),
      desc ? h('div', { class: 'hub-desc', text: desc }) : h('div', { class: 'hub-desc dim', text: g.metaStatus === 'pending' ? 'Fetching artwork and details…' : '' }),
      h(
        'div',
        { class: 'hub-stats' },
        running ? h('div', { class: 'pill running', html: `<i class="dot"></i>Running` }) : null,
        isInstalled(g) ? null : h('div', { class: 'pill', html: `${icon('download')}<span>${escapeHtml(t('Not installed'))}</span>` }),
        ownedPill,
        pt ? h('div', { class: 'pill hub-pt', html: `${icon('clock')}<span>${fmtPlaytime(pt)}</span>` }) : null
      )
    );
    // Its Steam achievements: the PS5's trophy box. A game with trophies shows
    // that, one without its play time: one or the other.
    const trophies = hasAchievements(g) ? cachedAchievements(g) : null;
    const box = h('button', { class: 'hub-trophy', tabindex: -1, onclick: () => openAchievements(findGame(g.id) || g) });
    // Not read yet: keep the play time back until we know, so it doesn't flash.
    this.fillStatBox(box, trophies, hasAchievements(g) && !trophies);
    if (hasAchievements(g)) this.main.querySelector('.hub-stats').append(box);
    // A Steam update waiting: "Update" instead of "Play" (like the PS5).
    // While it downloads, the button opens Downloads and the strip below shows how far it is.
    const dl = downloadFor(g);
    this.dlMode = dl ? (ACTIVE.has(dl.status) ? 'active' : 'update') : isInstalled(g) ? 'play' : 'download';
    this.dlStatus = dl ? dl.status : null;
    const dlRouter = { open: (name, params) => this.host.openView(name, params) };
    const primary = running
      ? { label: 'Continue', icon: 'play', primary: true, run: (el) => launchGame(findGame(g.id) || g, { from: el }) }
      : this.dlMode === 'update'
        ? { label: dl.status === 'error' ? 'Try Again' : 'Update', icon: 'download', primary: true, run: () => (isInstalled(g) ? startUpdate : startInstall)(findGame(g.id) || g) }
        : this.dlMode === 'active'
          ? {
              ...primaryDownloadMeta(dl),
              primary: true,
              run: (el) => openDownloadMenu(downloadFor(findGame(g.id) || g) || dl, el, { router: dlRouter, includeViewDownloads: true }),
            }
          : this.dlMode === 'download'
            ? { label: dlMeta.label, icon: dlMeta.icon, withIcon: true, primary: true, run: () => startInstall(findGame(g.id) || g) }
            : { label: 'Play', icon: 'play', primary: true, run: (el) => launchGame(findGame(g.id) || g, { from: el }) };
    this.actionDefs = [primary, { icon: 'more', round: true, label: 'Options', run: (el) => gameOptions(findGame(g.id) || g, el) }];
    if (this.dlMode === 'active' && dl.status === 'paused' && isInstalled(g)) this.actionDefs.splice(1, 0, { label: 'Play', icon: 'play', run: (el) => launchGame(findGame(g.id) || g, { from: el }) });

    const shots = g.screenshots || [];
    const m = { ...g.epicMeta, ...g.meta, description: g.meta?.description || g.epicMeta?.description };
    this.cardDefs = [
      {
        cls: 'card-progress',
        html: `
          <div class="card-head">${icon('clock')}<span>${t('Your Activity')}</span></div>
          <div class="stats3">
            <div><b>${pt ? fmtPlaytime(pt) : '—'}</b><span>${t('Play time')}</span></div>
            <div><b>${lastActive(g) ? escapeHtml(shortAgo(lastActive(g))) : '—'}</b><span>${t('Last played')}</span></div>
            <div><b>${g.launchCount || 0}</b><span>${t('Launches')}</span></div>
          </div>
          <div class="card-foot">${escapeHtml(t('Added {date}', { date: fmtDate(g.addedAt) }))}</div>`,
        run: (el) => launchGame(findGame(g.id) || g, { from: el }),
      },
      trophies && trophies.total ? this.trophyCard(g, trophies) : null,
      {
        cls: 'card-about',
        html: `
          <div class="card-head">${icon('info')}<span>${t('About')}</span></div>
          <div class="about-text">${escapeHtml(m.description || 'No description available yet. Use Options › Change Artwork › Find on Steam to match this game.')}</div>
          <div class="card-foot">${escapeHtml([m.developer, m.released ? new Date(m.released).getFullYear() : ''].filter(Boolean).join(' · '))}</div>`,
        run: () => this.showDetails(g),
      },
    ].filter(Boolean);
    if (hasAchievements(g)) this.loadTrophies(g);
    if (shots.length) {
      this.cardDefs.push({
        cls: 'card-media',
        html: `
          <div class="card-head">${icon('camera')}<span>${t('Screenshots')}</span><em>${shots.length}</em></div>
          <div class="shots">${shots
            .slice(0, 4)
            .map((s) => `<div class="shot" style="background-image:url('${s.thumb}')"></div>`)
            .join('')}</div>`,
        run: () => screenshotViewer(shots, 0),
      });
    }
    const cachedReq = canLoadRequirements(g) ? peekRequirements(g) : null;
    if (cachedReq) this.cardDefs.push(this.requirementsCard(cachedReq));
    else if (canLoadRequirements(g) && cachedReq === undefined) this.loadRequirements(g);
    this.cardDefs.push({
      cls: 'card-details',
      html: `
        <div class="card-head">${icon('folder')}<span>${t('Game Details')}</span></div>
        <dl class="kv">
          <dt>${t('Source')}</dt><dd>${escapeHtml(sourceName(g))}</dd>
          ${m.publisher ? `<dt>${t('Publisher')}</dt><dd>${escapeHtml(m.publisher)}</dd>` : ''}
          ${m.released ? `<dt>${t('Released')}</dt><dd>${escapeHtml(fmtDate(m.released))}</dd>` : ''}
          ${g.sizeOnDisk ? `<dt>${t('Size')}</dt><dd>${escapeHtml(fmtBytes(g.sizeOnDisk))}</dd>` : ''}
          ${g.steamAppId ? `<dt>${t('Steam App')}</dt><dd>${escapeHtml(g.steamAppId)}</dd>` : ''}
        </dl>
        ${isInstalled(g) ? `<div class="card-foot">${icon('external')} ${t('Open file location')}</div>` : ''}`,
      run: () => (isInstalled(g) ? showGameLocation(g) : this.showDetails(g)),
    });
  }

  trophyCard(g, d) {
    return { cls: 'card-trophies', html: trophyCardHtml(d, g), run: () => openAchievements(findGame(g.id) || g) };
  }

  requirementsCard(req) {
    return {
      cls: 'card-req',
      html: `
        <div class="card-head">${icon('display')}<span>${t('System Requirements')}</span></div>
        <div class="req-preview">${reqPreviewHtml(req)}</div>
        <div class="card-foot">${icon('info')}<span>${t('View full requirements')}</span></div>`,
      run: () => infoDialog({
        title: 'System Requirements',
        html: `<div class="sa-about">${reqHtml([req.minimum, req.recommended].filter(Boolean).join('\n\n'))}</div>`,
      }),
    };
  }

  loadRequirements(g) {
    clearTimeout(this.reqTimer);
    this.reqTimer = setTimeout(() => {
      this.reqTimer = 0;
      fetchRequirements(g).then((req) => {
        if (!req) return;
        const cur = this.item && this.item.type === 'game' ? this.item.game : null;
        if (!cur || cur.id !== g.id) return;
        if (this.cardDefs.some((c) => c.cls === 'card-req')) return;
        const detIdx = this.cardDefs.findIndex((c) => c.cls === 'card-details');
        const insertAt = detIdx >= 0 ? detIdx : this.cardDefs.length;
        const focused = !!(this.cardNav.current && this.cardNav.current.classList.contains('focused'));
        const idx = this.cardNav.index;
        this.cardDefs.splice(insertAt, 0, this.requirementsCard(req));
        this.cardsTrack.innerHTML = '';
        this.renderCards(true);
        if (focused) {
          const next = Math.max(0, Math.min(this.cardDefs.length - 1, idx >= insertAt ? idx + 1 : idx));
          this.cardNav.set(next, { silent: true });
        }
      }).catch(() => {});
    }, 180);
  }

  /**
   * Steam's answer for the game shown (quick: read from Steam on this PC):
   * the box and the card filled in, the card added or taken away when that
   * changed (focus stays on the same card).
   */
  loadTrophies(g) {
    achievementsFor(g, { rarity: true }).then((d) => {
      const cur = this.item && this.item.type === 'game' ? this.item.game : null;
      if (!cur || cur.id !== g.id) return;
      const has = !!(d && d.total);
      const box = this.main.querySelector('.hub-trophy');
      if (box) this.fillStatBox(box, d);
      const at = this.cardDefs.findIndex((c) => c.cls === 'card-trophies');
      if (has && at >= 0) {
        this.cardDefs[at] = this.trophyCard(g, d);
        const el = this.cardsTrack.querySelector('.card-trophies');
        if (el) el.innerHTML = this.cardDefs[at].html;
        return;
      }
      if (has === at >= 0) return;
      const focused = !!(this.cardNav.current && this.cardNav.current.classList.contains('focused'));
      const idx = this.cardNav.index;
      if (has) this.cardDefs.splice(1, 0, this.trophyCard(g, d));
      else this.cardDefs.splice(at, 1);
      this.cardsTrack.innerHTML = '';
      this.renderCards(true);
      const next = Math.max(0, Math.min(this.cardDefs.length - 1, has ? (idx >= 1 ? idx + 1 : idx) : idx > at ? idx - 1 : idx));
      if (focused) this.cardNav.set(next, { silent: true });
    });
  }

  /** The trophy box when the game has trophies (and then no play time pill), else the play time pill. */
  fillStatBox(box, d, pending = false) {
    const has = !!(d && d.total);
    if (has) box.innerHTML = trophyBoxHtml(d);
    box.classList.toggle('none', !has);
    const pill = this.main.querySelector('.hub-pt');
    if (pill) pill.style.display = has || pending ? 'none' : '';
  }

  /** The Game Library tile: nothing here; Home shows the library's covers instead (PS5). */
  buildLibrary() {
    this.actionDefs = [];
    this.cardDefs = [];
  }

  /** The Steam Store tile: what it is; ✕ or Down opens it (views/store.js). */
  buildStore() {
    this.actionDefs = [];
    this.cardDefs = [];
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'hub-title big', text: t('Steam Store') })),
      h('div', { class: 'hub-desc', text: t('Find new games and deals on Steam. Buying happens in Steam; games you own and free games download from here.') })
    );
  }

  /** The Epic Games Store tile: what it is; ✕ or Down opens it (views/store.js). */
  buildEpicStore() {
    this.actionDefs = [];
    this.cardDefs = [];
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'hub-title big', text: t('Epic Games Store') })),
      h('div', { class: 'hub-desc', text: t('Find new games, weekly freebies and deals on Epic Games. Buying and claiming happen on Epic; games you own download from here.') })
    );
  }

  /** The 3N Store tile: what it is; ✕ or Down opens it (views/store.js). */
  buildStore3n() {
    this.actionDefs = [];
    this.cardDefs = [];
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'hub-title big', text: t('3N Store') })),
      h('div', { class: 'hub-desc', text: t('Recompiled classics and exclusive PC ports curated for 3N Launcher. Download and play directly from here.') })
    );
  }

  /** Cloud gaming tile (Xbox Cloud Gaming / GeForce NOW). */
  buildCloudApp(kind) {
    const info = CLOUD_APPS[kind];
    if (!info) return;
    const running = isCloudRunning(kind);
    this.cardDefs = [];
    this.actionDefs = [
      running
        ? { label: 'Continue', icon: 'play', primary: true, run: () => continueCloudApp(kind) }
        : { label: 'Play', icon: 'play', primary: true, run: (el) => launchCloudApp(kind, 'fullscreen', { from: el }) },
      { icon: 'more', round: true, label: 'Options', run: (el) => cloudAppOptions(kind, el) },
    ];
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, cloudLogoEl(kind)),
      h('div', { class: 'hub-desc', text: t(info.desc) })
    );
    if (running) {
      this.main.append(
        h('div', { class: 'hub-stats' }, h('div', { class: 'pill running', html: `<i class="dot"></i>${escapeHtml(t('Running'))}` }))
      );
    }
  }

  /** Explore: no buttons or cards, its widgets instead (ui/explore.js). */
  buildExplore(animate) {
    this.actionDefs = [];
    this.cardDefs = [];
    if (!this.explore) return;
    this.explore.refresh();
    if (animate) {
      this.explore.el.classList.remove('enter');
      void this.explore.el.offsetWidth;
      this.explore.el.classList.add('enter');
    }
  }

  buildNowPlaying() {
    const m = sys.media || {};
    const cover = sys.art ? h('img', { class: 'np-cover', src: sys.art, alt: '' }) : h('div', { class: 'np-cover empty', html: icon('music') });
    this.main.append(
      h(
        'div',
        { class: 'hub-logo-wrap np-head' },
        cover,
        h(
          'div',
          { class: 'np-text' },
          h('div', { class: 'np-app', text: `${appName(m.app)} · ${t(m.status === 'Playing' ? 'Now playing' : m.status || '')}` }),
          h('div', { class: 'np-title', text: m.title || 'Unknown title' }),
          h('div', { class: 'np-artist', text: [m.artist, m.album].filter(Boolean).join(' · ') })
        )
      ),
      h('div', { class: 'np-progress' }, h('span', { class: 'np-t0' }), h('div', { class: 'np-bar', html: sliderHtml(0, 'thin') }), h('span', { class: 'np-t1' }))
    );
    const bar = this.main.querySelector('.np-bar');
    dragSlider(bar, (p) => {
      const cur = sys.media;
      if (!cur || !cur.canSeek || !(cur.duration > 0)) return;
      const sec = (p / 100) * cur.duration;
      seekLocal(sec);
      this.tickNowPlaying();
      clearTimeout(this.seekTimer);
      this.seekTimer = setTimeout(() => mediaCommand('seek', Math.round(sec)), 120);
    });
    const playing = m.status === 'Playing';
    this.actionDefs = [
      { label: playing ? 'Pause' : 'Play', icon: playing ? 'pause' : 'play', primary: true, withIcon: true, run: () => mediaCommand('toggle') },
      { icon: 'skipPrev', round: true, label: 'Previous', run: () => mediaCommand('prev') },
      { icon: 'skipNext', round: true, label: 'Next', run: () => mediaCommand('next') },
    ];
    const sessions = (m.sessions || []).filter((x) => x.app);
    if (sessions.length > 1) {
      this.actionDefs.push({
        icon: 'refresh',
        label: 'Switch Source',
        run: () => {
          const i = sessions.findIndex((x) => x.app === m.app);
          const next = sessions[(i + 1) % sessions.length];
          if (next) selectSession(next.app);
        },
      });
    }
    this.cardDefs = [];
    this.tickNowPlaying();
  }

  tickNowPlaying() {
    if (!this.item || this.item.type !== 'nowplaying') return;
    const m = sys.media;
    if (!m || !m.active) return;
    // Playback changes update existing controls so tab-entry animations keep running.
    const playing = m.status === 'Playing';
    const label = playing ? 'Pause' : 'Play';
    const app = this.main.querySelector('.np-app');
    if (app) app.textContent = `${appName(m.app)} · ${t(playing ? 'Now playing' : m.status || '')}`;
    const action = this.actionDefs[0];
    if (action) {
      action.label = label;
      action.icon = playing ? 'pause' : 'play';
      const button = this.main.querySelector('.hub-actions .hub-btn.primary');
      if (button && button.title !== t(label)) {
        button.title = t(label);
        button.innerHTML = `${icon(action.icon)}<span>${escapeHtml(t(label))}</span>`;
      }
    }
    const pos = mediaPosition();
    setSlider(this.main.querySelector('.np-bar'), m.duration > 0 ? (pos / m.duration) * 100 : 0);
    const t0 = this.main.querySelector('.np-t0');
    const t1 = this.main.querySelector('.np-t1');
    if (t0) t0.textContent = fmtTime(pos);
    if (t1) t1.textContent = m.duration > 0 ? fmtTime(m.duration) : '';
  }

  buildYouTube() {
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'yt-wordmark' }, youtubeMark(), h('span', { text: 'YouTube' })))
    );
    this.actionDefs = [{ label: 'Start', primary: true, run: () => this.host.openTV() }];
    this.cardDefs = [];
  }

  buildDiscord() {
    const call = webInCall() ? discordWeb.state?.call : null;
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'dc-wordmark' }, discordMark(), h('span', { text: 'Discord' }))),
      h('div', {
        class: `hub-desc${call ? ' dc-hub-live' : ''}`,
        text: call
          ? (call.deafened ? t('In voice call · Deafened') : call.muted ? t('In voice call · Muted') : t('In voice call · {name}', { name: call.title || 'Discord' }))
          : t('Messages and voice calls'),
      })
    );
    this.actionDefs = call
      ? [
          { label: 'Continue', primary: true, run: () => this.host.openDiscordApp() },
          { label: 'Leave Call', icon: 'phoneOff', run: () => discordWebCmd('leave') },
        ]
      : [{ label: 'Start', primary: true, run: () => this.host.openDiscordApp() }];
    this.cardDefs = [];
  }

  buildMediaEmpty() {
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'hub-title big', text: t('Media') })),
      h('div', {
        class: 'hub-desc',
        text: t('Keep apps like music, video and streaming services here. Open the options menu on any entry and choose “Move to Media”.'),
      })
    );
    this.actionDefs = [{ label: 'Open Library', icon: 'library', primary: true, run: () => this.host.openView('library', { tab: 'media' }) }];
    this.cardDefs = [];
  }

  buildWelcome() {
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'hub-title big', text: t('Welcome') })),
      h('div', {
        class: 'hub-desc',
        text: t('Add your games to get started. Choose a folder that contains game shortcuts, or scan Steam and Epic Games. Banners, hero art and logos are downloaded automatically.'),
      })
    );
    this.actionDefs = [
      { label: 'Add Game Folder', icon: 'folderPlus', primary: true, run: () => addGameFolder() },
      { label: 'Scan for Games', icon: 'refresh', run: () => api.scan() },
    ];
    this.cardDefs = [];
  }

  /* ---------------------------------------------------------------- */

  renderActions(keep = 0) {
    const row = h('div', { class: 'hub-actions' });
    const els = this.actionDefs.map((a, i) => {
      const el = h('button', {
        class: `hub-btn${a.primary ? ' primary' : ''}${a.round ? ' round' : ''} fx`,
        html: `${a.round ? icon(a.icon) : `${a.primary && !a.withIcon ? '' : icon(a.icon)}<span>${escapeHtml(t(a.label))}</span>`}`,
        title: t(a.label),
        onmouseenter: () => mouseActive() && this.host.onFocusRequest('actions', i, 'hover'),
        onclick: () => {
          this.host.onFocusRequest('actions', i, 'click');
          this.activateAction(i);
        },
      });
      return el;
    });
    row.append(...els);
    this.main.append(row);
    if (this.item && this.item.type === 'game') {
      this.main.append(
        h('div', { class: 'hub-dl' }, h('div', { class: 'hdl-text' }, h('span', { class: 'hdl-state' }), h('span', { class: 'hdl-info' })), h('div', { class: 'hdl-bar' }, h('i')))
      );
      this.paintDownload(downloadFor(findGame(this.item.game.id) || this.item.game));
    }
    const wasFocused = this.actions.current && this.actions.current.classList.contains('focused');
    this.actions = new FocusList(els, { index: Math.min(Math.max(keep, 0), els.length - 1) });
    if (!wasFocused) this.actions.blur();
  }

  renderCards(keepScroll = false) {
    const els = this.cardDefs.map((c, i) => {
      const el = h('button', {
        class: `hub-card fx ${c.cls || ''}`,
        html: c.html || '',
        onmouseenter: () => mouseActive() && this.host.onFocusRequest('cards', i, 'hover'),
        onclick: () => {
          this.host.onFocusRequest('cards', i, 'click');
          this.activateCard(i);
        },
      });
      if (c.build) el.append(c.build());
      el.style.animationDelay = `${0.05 * i}s`;
      return el;
    });
    this.cardsTrack.append(...els);
    this.cards.classList.toggle('empty', !els.length);
    const wasFocused = this.cardNav.current && this.cardNav.current.classList.contains('focused');
    const keepIdx = keepScroll && this.cardNav.index > 0 ? this.cardNav.index : 0;
    this.cardNav = new FocusList(els, { index: Math.min(keepIdx, Math.max(0, els.length - 1)), onChange: (el) => this.scrollCards(el) });
    if (!wasFocused) this.cardNav.blur();
    if (!keepScroll) this.cardsTrack.style.transform = '';
    else if (this.cardNav.current) this.scrollCards(this.cardNav.current);
  }

  scrollCards(el) {
    if (!el) return;
    const vw = this.cards.clientWidth;
    const left = el.offsetLeft;
    const right = left + el.offsetWidth;
    const cur = -(parseFloat((this.cardsTrack.style.transform.match(/-?[\d.]+/) || [0])[0]) || 0);
    let next = cur;
    const pad = vw * 0.09;
    if (right - cur > vw - pad) next = right - vw + pad;
    if (left - cur < pad) next = Math.max(0, left - pad);
    this.cardsTrack.style.transform = `translateX(${-next}px)`;
  }

  /** from: what was pressed instead of the button (a game's cover on the home screen). */
  activateAction(i, from = null) {
    const a = this.actionDefs[i];
    if (a && a.run) a.run(from || this.actions.els[i]);
  }

  activateCard(i) {
    const c = this.cardDefs[i];
    if (c && c.run) c.run(this.cardNav.els[i]);
  }

  hasCards() {
    return this.cardDefs.length > 0;
  }

  showDetails(g) {
    const m = { ...g.epicMeta, ...g.meta, description: g.meta?.description || g.epicMeta?.description };
    const rows = [
      ['Developer', m.developer],
      ['Publisher', m.publisher],
      ['Franchise', m.franchise],
      ['Released', m.released ? fmtDate(m.released) : ''],
      ['Source', sourceName(g)],
      ['Steam App ID', g.steamAppId],
      ['Title ID', g.titleId],
      ['Install folder', g.installDir],
      [g.source === 'emulator' ? 'Game File' : 'Shortcut', g.path],
      ['Launch', g.launch ? g.launch.target : ''],
    ].filter(([, v]) => v);
    infoDialog({
      title: g.name,
      html: `${m.description ? `<p>${escapeHtml(m.description)}</p>` : ''}<dl class="kv big">${rows.map(([k, v]) => `<dt>${escapeHtml(t(k))}</dt><dd>${escapeHtml(v)}</dd>`).join('')}</dl>`,
    });
  }
}

function shortAgo(ts) {
  const days = Math.floor((Date.now() - ts) / 86400000);
  if (days < 1) return t('Today');
  if (days === 1) return t('Yesterday');
  if (days < 30) return t('{n}d ago', { n: days });
  return new Date(ts).toLocaleDateString(language(), { month: 'short', day: 'numeric' });
}

export async function addGamesMenu(anchor, beforeBrowse = () => {}) {
  const { optionsMenu } = await import('./dialogs.js');
  return optionsMenu({
    title: 'Add Games',
    anchor,
    items: [
      { label: 'Add Game Folder…', icon: 'folderPlus', run: () => { beforeBrowse(); return addGameFolder(); } },
      { label: 'Add Games from Files…', icon: 'file', run: () => { beforeBrowse(); return addGameFiles(); } },
      { label: 'Scan for Games Now', icon: 'refresh', run: () => api.scan() },
    ],
  });
}

export { timeAgo };
