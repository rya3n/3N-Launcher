// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Aris — https://github.com/arisqz/PS5-GameLauncher

// Full-screen PS5-style Discord console app (WebView2 `persist:discord-web`):
// - Zero Client ID / Client Secret / Developer Portal (1-click QR code or password sign-in).
// - Zero RAM when idle: WebView2 is ONLY created while open or during an active voice call,
//   and is destroyed 100% (`ICoreWebView2Controller::Close()` + `DestroyWindow`) on exit outside a call.
// - During a voice call: keeps running audio-only in the background (`visible: false`, 0 GPU draw)
//   even while playing games, with Mute/Deafen/Leave in the top bar, Party tab & in-game Control Center;
//   destroys itself 100% the instant the call ends.
// - Automatically parks YouTube TV & pauses ambient music while open so two heavy media apps never overlap.
// - Main window only (never imported in overlay.html).

import { h, clamp, escapeHtml } from '../util.js';
import { api, state, on, emit, pushNotification, setSetting } from '../state.js';
import { sfx } from '../sound.js';
import { icon } from '../icons.js';
import { mountOverlay } from './overlay.js';
import { renderHints } from './glyphs.js';
import { WebPointer } from './webpointer.js';
import { optionsMenu } from './dialogs.js';
import { discordMark } from './tiles.js';
import { parkYouTube } from './tv.js';
import { discordWeb } from '../discord.js';
import { t } from '../i18n.js';

const PARTITION = 'persist:discord-web';
const DISCORD_LOGIN = 'https://discord.com/login';
const DISCORD_ME = 'https://discord.com/channels/@me';

const PS5_SKIN_CSS = `
/* 3N Launcher lightweight Discord polish */
[class*="notice_"][class*="colorBrand"],
[class*="downloadApps"],
a[href*="/download"],
[aria-label*="Get Nitro" i],
[aria-label*="Obter Nitro" i],
[aria-label*="Download Apps" i],
[aria-label*="Baixar aplicativos" i] {
  display: none !important;
}
::-webkit-scrollbar { width: 6px !important; height: 6px !important; }
::-webkit-scrollbar-thumb { background: rgba(255, 255, 255, 0.16) !important; border-radius: 99px !important; }
::-webkit-scrollbar-track { background: transparent !important; }
@media (prefers-reduced-motion: reduce) {
  *, *::before, *::after { animation-duration: 0.01ms !important; transition-duration: 0.01ms !important; }
}
`;

let initialized = false;
let bgHost = null;
let guest = null; // <webview> element kept alive in #dcw-bg-host or active overlay
let activeOverlay = null;
let callPollTimer = 0;
let refreshInFlight = false;
let settlingClose = false;
let lastSnap = { signedIn: false, loading: false, user: null, friends: [], call: null, error: null };
let bgCallNotified = false;
let pendingClearCookies = false;

function ensureBgHost() {
  if (bgHost && bgHost.isConnected) return bgHost;
  bgHost = h('div', { class: 'dcw-bg-host', id: 'dcw-bg-host' });
  document.body.append(bgHost);
  return bgHost;
}

function getUa() {
  return navigator.userAgent.replace(/ (?:Electron|ps5[\w-]*)\/\S+/gi, '');
}

function ensureGuest({ startUrl = DISCORD_ME, clearCookies = false } = {}) {
  if (guest && guest.isConnected && !clearCookies) return guest;
  if (guest) {
    try { guest.remove(); } catch {}
    try { guest.disposeGuest?.(); } catch {}
    guest = null;
  }
  const host = ensureBgHost();
  const w = document.createElement('webview');
  w.className = 'su-webview';
  w.setAttribute('partition', PARTITION);
  if (clearCookies) w.setAttribute('clearcookies', '1');
  w.setAttribute('allowpopups', '');
  w.setAttribute('useragent', getUa());
  w.setAttribute('src', startUrl);
  guest = w;

  w.addEventListener('dom-ready', () => {
    if (guest !== w) return;
    w._ready = true;
    injectPs5Skin(w).catch(() => {});
    if (activeOverlay && activeOverlay.root) {
      activeOverlay.root.classList.remove('loading');
    }
    readAndPublish(w).catch(() => {});
  });
  w.addEventListener('did-start-navigation', (e) => {
    if (guest !== w || !e.isMainFrame || e.isInPlace) return;
    if (activeOverlay && activeOverlay.root && activeOverlay.isLogin) {
      activeOverlay.root.classList.add('loading');
    }
  });
  w.addEventListener('did-fail-load', (e) => {
    if (guest !== w || !e.isMainFrame) return;
    if (activeOverlay && activeOverlay.root) activeOverlay.root.classList.remove('loading');
  });
  w.addEventListener('close', () => {
    if (guest !== w) return;
    if (activeOverlay) activeOverlay.close();
  });

  host.prepend(w);
  return w;
}

function stopCallPoll() {
  clearInterval(callPollTimer);
  callPollTimer = 0;
}

function destroyGuest(target = guest) {
  stopCallPoll();
  if (!target || target !== guest) return;
  try { target.remove(); } catch {}
  try { target.disposeGuest?.(); } catch {}
  guest = null;
  bgCallNotified = false;
}

function startCallPoll() {
  if (callPollTimer) return;
  // Relaxed 4s poll during background voice calls keeps CPU overhead near zero while playing.
  callPollTimer = setInterval(() => {
    if (!guest || !guest._ready || guest._parked) {
      stopCallPoll();
      return;
    }
    if (!lastSnap.call?.active && !activeOverlay) {
      destroyGuest(guest);
      return;
    }
    readAndPublish(guest).catch(() => {});
  }, 4000);
}

async function settleAfterClose(w) {
  if (!w || guest !== w || activeOverlay || settlingClose) return;
  settlingClose = true;
  try {
    if (w._ready) {
      await Promise.race([
        readAndPublish(w).catch(() => {}),
        new Promise((r) => setTimeout(r, 450)),
      ]);
    }
    if (guest !== w || activeOverlay) return;
    if (lastSnap.call?.active) {
      startCallPoll();
      if (!bgCallNotified) {
        bgCallNotified = true;
        pushNotification({
          template: 'A',
          title: 'Discord voice call active',
          body: 'Use the Control Center to mute, deafen or leave while playing.',
          icon: 'party',
        });
      }
    } else {
      destroyGuest(w);
    }
  } finally {
    settlingClose = false;
  }
}

async function ensureUnparked(web) {
  if (!web) return;
  if (web._parked) {
    await web.setParked?.(false).catch(() => {});
  }
}

async function injectPs5Skin(web) {
  if (!web || !web._ready) return;
  const cssJson = JSON.stringify(PS5_SKIN_CSS);
  await web.executeJavaScript(`(() => {
    try {
      let st = document.getElementById('ps5-discord-skin');
      if (!st) {
        st = document.createElement('style');
        st.id = 'ps5-discord-skin';
        (document.head || document.documentElement).appendChild(st);
      }
      const css = ${cssJson};
      if (st.textContent !== css) st.textContent = css;
      return true;
    } catch { return false; }
  })()`).catch(() => {});
}

async function waitReady(web, timeoutMs = 15000) {
  const until = Date.now() + timeoutMs;
  while (Date.now() < until) {
    if (!web || !web.isConnected || web !== guest) return false;
    if (web._ready) return true;
    await new Promise((r) => setTimeout(r, 150));
  }
  return !!(web && web._ready);
}

async function readSnapshot(web) {
  if (!web || !web._ready || !web.isConnected) return null;
  const raw = await web.executeJavaScript(`(() => {
    try {
      const path = location.pathname || '';
      const hasLoginForm = !!document.querySelector('input[name="email"], input[name="password"]');
      const onAuthPage = /^\\/(login|register|verify|reset)/i.test(path) || hasLoginForm;
      if (onAuthPage && !path.startsWith('/channels/')) {
        return JSON.stringify({ signedIn: false, loading: false, user: null, friends: [], call: null, error: null });
      }
      const onChannels = path.startsWith('/channels/');
      const muteBtn = Array.from(document.querySelectorAll('button[aria-label]')).find((b) => {
        const l = (b.getAttribute('aria-label') || '').trim();
        return /\\b(mute|unmute|silenciar|mutar|desativar\\s+[áa]udio|ativar\\s+microfone|reativar\\s+microfone)\\b/i.test(l) && !/(deafen|undeafen|ensurdecer|desensurdecer|server|servidor|channel|canal)/i.test(l);
      });
      const deafBtn = Array.from(document.querySelectorAll('button[aria-label]')).find((b) => {
        const l = (b.getAttribute('aria-label') || '').trim();
        return /\\b(deafen|undeafen|ensurdecer|desensurdecer|desativar\\s+som)\\b/i.test(l) && !/(server|servidor)/i.test(l);
      });
      const disconnectBtn = Array.from(document.querySelectorAll('button[aria-label]')).find((b) => {
        const l = (b.getAttribute('aria-label') || '').trim();
        return /\\b(disconnect|desconectar|encerrar\\s+chamada|sair\\s+da\\s+chamada|leave\\s+call|leave\\s+voice)\\b/i.test(l);
      });

      if (!onChannels && !muteBtn) {
        return JSON.stringify({ signedIn: false, loading: document.readyState !== 'complete', user: null, friends: [], call: null, error: null });
      }

      let user = null;
      if (muteBtn) {
        let box = muteBtn.parentElement;
        for (let i = 0; i < 6 && box; i++) {
          if (box.querySelector('img[src*="cdn.discordapp.com/avatars/"]')) break;
          box = box.parentElement;
        }
        if (box) {
          const av = box.querySelector('img[src*="cdn.discordapp.com/avatars/"]');
          const textNode = Array.from(box.querySelectorAll('div, span')).find((el) => {
            if (el.children.length) return false;
            const txt = (el.textContent || '').trim();
            return txt.length >= 1 && txt.length <= 48 && !/^(online|idle|dnd|invisible|offline|ausente|ocupado|disponível|invisível)$/i.test(txt);
          });
          if (textNode || av) {
            user = {
              name: (textNode && textNode.textContent.trim()) || 'Discord',
              avatar: (av && (av.currentSrc || av.src)) || '',
            };
          }
        }
      }

      let call = null;
      if (disconnectBtn) {
        let rtc = disconnectBtn.parentElement;
        for (let i = 0; i < 6 && rtc; i++) {
          if (rtc.querySelector('a[href^="/channels/"]')) break;
          rtc = rtc.parentElement;
        }
        const chLink = rtc ? rtc.querySelector('a[href^="/channels/"]') : null;
        const chHref = chLink ? (chLink.getAttribute('href') || '') : '';
        const chMatch = chHref.match(/\\/channels\\/(?:@me|\\d+)\\/(\\d{15,22})/);
        const title = chLink ? (chLink.textContent || '').trim() : '';
        call = {
          active: true,
          title: title || 'Discord',
          muted: !!(muteBtn && muteBtn.getAttribute('aria-checked') === 'true'),
          deafened: !!(deafBtn && deafBtn.getAttribute('aria-checked') === 'true'),
          channelId: chMatch ? chMatch[1] : '',
        };
      }

      return JSON.stringify({
        signedIn: true,
        loading: false,
        user,
        friends: [],
        call,
        error: null,
      });
    } catch (e) {
      return JSON.stringify({ signedIn: false, loading: false, user: null, friends: [], call: null, error: String((e && e.message) || e).slice(0, 180) });
    }
  })()`);
  if (!raw || raw === 'null') return null;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

async function readAndPublish(web) {
  const snap = await readSnapshot(web);
  if (!snap) return lastSnap;
  lastSnap = snap;
  try {
    const clean = await api.discordWebPublish(snap);
    if (clean) lastSnap = clean;
  } catch {}
  if (activeOverlay && activeOverlay.syncHeader) activeOverlay.syncHeader();
  if (lastSnap.call?.active) {
    if (!activeOverlay) startCallPoll();
  } else if (!activeOverlay && !refreshInFlight && !settlingClose) {
    destroyGuest(web);
  }
  return lastSnap;
}

async function clickControl(web, kind) {
  if (!web || !web._ready) return false;
  const ok = await web.executeJavaScript(`(() => {
    const kind = ${JSON.stringify(kind)};
    const btns = Array.from(document.querySelectorAll('button[aria-label], [role="button"][aria-label]'));
    let target = null;
    if (kind === 'mute') {
      target = btns.find((b) => {
        const l = (b.getAttribute('aria-label') || '').trim();
        return /\\b(mute|unmute|silenciar|mutar|desativar\\s+[áa]udio|ativar\\s+microfone|reativar\\s+microfone)\\b/i.test(l) && !/(deafen|undeafen|ensurdecer|desensurdecer|server|servidor|channel|canal)/i.test(l);
      });
    } else if (kind === 'deaf') {
      target = btns.find((b) => {
        const l = (b.getAttribute('aria-label') || '').trim();
        return /\\b(deafen|undeafen|ensurdecer|desensurdecer|desativar\\s+som)\\b/i.test(l) && !/(server|servidor)/i.test(l);
      });
    } else if (kind === 'leave') {
      target = btns.find((b) => {
        const l = (b.getAttribute('aria-label') || '').trim();
        return /\\b(disconnect|desconectar|encerrar\\s+chamada|sair\\s+da\\s+chamada|leave\\s+call|leave\\s+voice)\\b/i.test(l);
      });
    }
    if (!target) return false;
    target.click();
    return true;
  })()`).catch(() => false);
  setTimeout(() => guest && !guest._parked && readAndPublish(guest).catch(() => {}), 300);
  setTimeout(() => guest && !guest._parked && readAndPublish(guest).catch(() => {}), 950);
  return !!ok;
}

async function runWebAction(cmd) {
  if (!cmd || !cmd.action) return;
  if (cmd.action === 'refresh') return refreshDiscordWeb();
  if (!guest || !guest._ready) {
    if (!state.settings.discordWebConnected) return;
    const w = ensureGuest({ startUrl: DISCORD_ME });
    await waitReady(w);
  }
  await ensureUnparked(guest);
  await clickControl(guest, cmd.action);
  if (cmd.action === 'leave' && !activeOverlay) {
    setTimeout(() => guest && !activeOverlay && !lastSnap.call?.active && destroyGuest(guest), 1200);
  } else if (!activeOverlay && !lastSnap.call?.active) {
    destroyGuest(guest);
  }
}

export async function refreshDiscordWeb() {
  if (refreshInFlight) return lastSnap;
  if (!guest && !state.settings.discordWebConnected) return lastSnap;
  refreshInFlight = true;
  try {
    const w = ensureGuest({ startUrl: DISCORD_ME });
    await ensureUnparked(w);
    const ready = await waitReady(w, 12000);
    if (!ready) return lastSnap;
    const curUrl = (() => { try { return w.getURL(); } catch { return ''; } })();
    if (curUrl && !curUrl.includes('/channels/') && !lastSnap.call?.active) {
      w.loadURL(DISCORD_ME).catch(() => {});
      await new Promise((r) => setTimeout(r, 1500));
    }
    return await readAndPublish(w);
  } finally {
    refreshInFlight = false;
    if (!activeOverlay && !lastSnap.call?.active) destroyGuest(guest);
  }
}

export function initDiscordWeb() {
  if (initialized) return;
  initialized = true;
  api.on('discord:webCmd', (cmd) => {
    runWebAction(cmd).catch(() => {});
  });
  on('sleep', (asleep) => {
    if (!asleep) return;
    if (!guest || activeOverlay) return;
    if (lastSnap.call?.active) {
      startCallPoll();
      return;
    }
    destroyGuest(guest);
  });
}

export function signInDiscordWeb({ fresh = false } = {}) {
  if (activeOverlay) activeOverlay.close();
  parkYouTube();
  const wipe = fresh || pendingClearCookies || !state.settings.discordWebConnected;
  pendingClearCookies = false;
  return new Promise((resolve) => {
    const w = ensureGuest({ startUrl: DISCORD_LOGIN, clearCookies: wipe });
    if (!wipe) ensureUnparked(w).catch(() => {});

    const titleEl = h('span', { class: 'dcw-title', text: t('Sign In to Discord') });
    const subEl = h('span', { class: 'dcw-sub', text: t('Scan the QR code with Discord on your phone or sign in below.') });
    const head = h(
      'header',
      { class: 'dcw-head dcw-head-login' },
      h('div', { class: 'dcw-peer' }, h('span', { class: 'dcw-badge', html: icon('discord') }), h('div', { class: 'dcw-meta' }, titleEl, subEl))
    );
    const body = h('div', { class: 'psb-body dcw-body loading' }, h('div', { class: 'su-web-load', html: '<span class="spinner"></span>' }));
    body.prepend(w);
    injectPs5Skin(w).catch(() => {});

    const frame = h('div', { class: 'psb-frame dcw-frame dcw-login' }, head, body);
    const hints = h('div', { class: 'psb-hints' });
    renderHints(hints, [['rstick', 'Move'], ['confirm', 'Click'], ['back', 'Cancel']]);
    const stage = h('div', { class: 'psb-stage dcw-stage' }, frame, hints);
    const root = h('div', { class: 'overlay psb-overlay dcw-overlay' }, stage);
    root.addEventListener('mousedown', (e) => {
      if (e.target === root || e.target === stage) {
        e.preventDefault();
        finish(false);
      }
    });

    const pointer = new WebPointer(body, { getWeb: () => w, onWake: () => pointer.show() });
    let finished = false;
    let checking = false;

    const checkSignedIn = async () => {
      if (finished || checking || guest !== w || !w._ready) return;
      checking = true;
      try {
        const snap = await readSnapshot(w);
        if (snap && snap.signedIn) {
          lastSnap = snap;
          await setSetting('discordWebConnected', true).catch(() => {});
          await api.discordWebPublish(snap).catch(() => {});
          pushNotification({
            template: 'A',
            title: 'Discord connected',
            body: snap.user ? t('Signed in as {name}', { name: snap.user.name }) : t('Open Discord anytime from Media or Social.'),
            icon: 'party',
            image: snap.user?.avatar || null,
          });
          finish(true);
        }
      } catch {} finally {
        checking = false;
      }
    };

    const timer = setInterval(checkSignedIn, 750);

    const ctl = mountOverlay(
      root,
      (action) => {
        if (action === 'back') {
          sfx.back();
          finish(false);
        } else if (action === 'confirm') {
          pointer.click();
        } else if (action === 'up' || action === 'down') {
          pointer.scroll(action === 'up' ? -1 : 1);
        } else {
          sfx.bump();
        }
        return true;
      },
      {
        dimApp: true,
        onClose: () => {
          if (finished) return;
          finished = true;
          clearInterval(timer);
          pointer.destroy();
          if (activeOverlay && activeOverlay.ctl === ctl) activeOverlay = null;
          if (!lastSnap.call?.active) destroyGuest(w);
          else if (guest === w) { ensureBgHost().prepend(w); w.blur(); startCallPoll(); }
          resolve(false);
        },
      }
    );

    activeOverlay = { ctl, root, body, web: w, head, pointer, isLogin: true, syncHeader: () => {}, close: () => finish(false) };
    if (w._ready) {
      body.classList.remove('loading');
      checkSignedIn();
    }
    sfx.open();
    requestAnimationFrame(() => requestAnimationFrame(() => !finished && pointer.show()));

    function finish(ok) {
      if (finished) return;
      finished = true;
      clearInterval(timer);
      if (ok) sfx.select();
      pointer.destroy();
      if (activeOverlay && activeOverlay.ctl === ctl) activeOverlay = null;
      ctl.close();
      if (!lastSnap.call?.active) destroyGuest(w);
      else if (guest === w) { ensureBgHost().prepend(w); w.blur(); startCallPoll(); }
      resolve(ok);
    }
  });
}

export async function openDiscordChat() {
  if (activeOverlay) activeOverlay.close();
  // Ensure YouTube TV is parked & suspended before opening Discord full-screen.
  parkYouTube();
  const w = ensureGuest({ startUrl: DISCORD_ME });
  await ensureUnparked(w);

  let zoom = 1;
  let closed = false;
  let snapPoll = 0;

  const badgeEl = h('span', { class: 'dc-app-badge', html: icon('discord') });
  const titleEl = h('span', { class: 'dc-app-title', text: 'Discord' });
  const subEl = h('span', { class: 'dc-app-sub' });
  const muteBtn = h('button', { class: 'dcw-btn dc-mini fx', title: t('Mute') });
  const deafBtn = h('button', { class: 'dcw-btn dc-mini fx', title: t('Deafen') });
  const leaveBtn = h('button', { class: 'dcw-btn dcw-call live dc-mini fx', title: t('Leave') });
  const exitBtn = h('button', { class: 'dcw-btn dc-exit-btn fx' });

  const bar = h(
    'header',
    { class: 'dc-app-bar' },
    h('div', { class: 'dc-app-left' }, badgeEl, titleEl, subEl),
    h('div', { class: 'dc-app-right' }, muteBtn, deafBtn, leaveBtn, exitBtn)
  );

  const splash = h('div', { class: 'dc-splash' }, discordMark());
  const body = h('div', { class: 'dc-app-body' }, splash);
  // Synchronous reparent from #dcw-bg-host keeps live WebView2 & WebRTC call intact.
  body.prepend(w);

  const root = h('div', { class: `overlay dc-app${w._ready ? '' : ' loading'}` }, bar, body);
  const pointer = new WebPointer(body, { getWeb: () => w, onWake: () => pointer.show() });

  const syncHeader = () => {
    const cur = discordWeb.state || lastSnap;
    const call = cur && cur.call && cur.call.active ? cur.call : null;
    if (call) {
      subEl.textContent = call.deafened ? t('In voice call · Deafened') : call.muted ? t('In voice call · Muted') : t('In voice call · {name}', { name: call.title || 'Discord' });
      subEl.classList.add('live');
      muteBtn.innerHTML = icon(call.muted ? 'micOff' : 'mic');
      muteBtn.classList.toggle('danger', !!call.muted);
      deafBtn.innerHTML = icon(call.deafened ? 'headphonesOff' : 'headphones');
      deafBtn.classList.toggle('danger', !!call.deafened);
      leaveBtn.innerHTML = `${icon('phoneOff')}<span>${escapeHtml(t('Leave'))}</span>`;
      muteBtn.style.display = '';
      deafBtn.style.display = '';
      leaveBtn.style.display = '';
      exitBtn.innerHTML = `${icon('back')}<span>${escapeHtml(t('Back (Keep Call)'))}</span>`;
    } else {
      subEl.textContent = '';
      subEl.classList.remove('live');
      muteBtn.style.display = 'none';
      deafBtn.style.display = 'none';
      leaveBtn.style.display = 'none';
      exitBtn.innerHTML = `${icon('close')}<span>${escapeHtml(t('Close Discord'))}</span>`;
    }
  };

  const applyZoom = (next) => {
    zoom = clamp(Math.round(next * 100) / 100, 0.75, 1.5);
    try { w.setZoomFactor(zoom); } catch {}
  };

  muteBtn.addEventListener('click', () => (sfx.select(), clickControl(w, 'mute')));
  deafBtn.addEventListener('click', () => (sfx.select(), clickControl(w, 'deaf')));
  leaveBtn.addEventListener('click', () => (sfx.select(), clickControl(w, 'leave')));
  exitBtn.addEventListener('click', () => (sfx.back(), finish()));

  const openMenu = async () => {
    const call = lastSnap.call?.active;
    const items = [
      call ? { id: 'mute', label: lastSnap.call.muted ? 'Unmute' : 'Mute', icon: lastSnap.call.muted ? 'mic' : 'micOff' } : null,
      call ? { id: 'deaf', label: lastSnap.call.deafened ? 'Undeafen' : 'Deafen', icon: lastSnap.call.deafened ? 'headphones' : 'headphonesOff' } : null,
      call ? { id: 'leave', label: 'Leave Call', icon: 'phoneOff', danger: true } : null,
      !call ? { id: 'reload', label: 'Reload', icon: 'refresh' } : null,
      { id: 'close', label: call ? 'Back (Keep Call)' : 'Close Discord', icon: call ? 'back' : 'close' },
    ].filter(Boolean);
    const choice = await optionsMenu({ title: 'Discord', anchor: bar, items });
    if (!choice || closed) return;
    if (choice.id === 'leave' || choice.id === 'mute' || choice.id === 'deaf') clickControl(w, choice.id);
    else if (choice.id === 'reload' && !lastSnap.call?.active) w.reload?.();
    else if (choice.id === 'close') finish();
  };

  const ctl = mountOverlay(
    root,
    (action) => {
      if (action === 'back') {
        sfx.back();
        finish();
      } else if (action === 'confirm') {
        pointer.click();
      } else if (action === 'up' || action === 'down') {
        pointer.scroll(action === 'up' ? -1 : 1);
      } else if (action === 'l3') {
        applyZoom(zoom - 0.1);
      } else if (action === 'r3') {
        applyZoom(zoom + 0.1);
      } else if (action === 'options') {
        openMenu();
      } else {
        sfx.bump();
      }
      return true;
    },
    { dimApp: true, onClose: cleanup }
  );

  activeOverlay = { ctl, root, body, web: w, head: bar, pointer, isLogin: false, syncHeader, close: finish };
  syncHeader();
  emit('trailer-audio', true);
  sfx.open();

  if (w._ready) {
    injectPs5Skin(w).catch(() => {});
    readAndPublish(w).catch(() => {});
  } else {
    waitReady(w).then(async (ok) => {
      if (!ok || closed) return;
      root.classList.remove('loading');
      await injectPs5Skin(w).catch(() => {});
      readAndPublish(w).catch(() => {});
    });
  }

  snapPoll = setInterval(() => {
    if (closed || guest !== w || !w._ready) return;
    readAndPublish(w).catch(() => {});
  }, 3000);

  function cleanup() {
    if (closed) return;
    closed = true;
    clearInterval(snapPoll);
    pointer.destroy();
    emit('trailer-audio', false);
    if (activeOverlay && activeOverlay.ctl === ctl) activeOverlay = null;
    if (guest === w) {
      ensureBgHost().prepend(w);
      w.blur();
      settleAfterClose(w);
    }
  }

  function finish() {
    if (closed) return;
    cleanup();
    ctl.close();
  }

  return ctl;
}

export async function signOutDiscordWeb() {
  if (activeOverlay) activeOverlay.close();
  destroyGuest(guest);
  lastSnap = { signedIn: false, loading: false, user: null, friends: [], call: null, error: null };
  await setSetting('discordWebConnected', false).catch(() => {});
  await api.discordWebPublish(lastSnap).catch(() => {});
  pendingClearCookies = true;
}
