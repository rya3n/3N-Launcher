// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Aris — https://github.com/arisqz/PS5-GameLauncher

// Embedded 1-click Discord Web (WebView2 `persist:discord-web`):
// - Zero Client ID / Client Secret / Developer Portal required (sign in with QR or password).
// - Lazy creation (0 MB RAM on cold boot until signed in / opened).
// - Automatic native WebView2 suspension (TrySuspend + LOW memory target) when idle & not in a call.
// - Synchronous <webview> reparenting between hidden #dcw-bg-host and the PS5 Chat Overlay so live
//   voice calls keep running seamlessly in the background while playing games.
// - Main window only (never imported in overlay.html).

import { h, clamp, escapeHtml } from '../util.js';
import { api, state, on, pushNotification, setSetting } from '../state.js';
import { sfx } from '../sound.js';
import { icon } from '../icons.js';
import { mountOverlay } from './overlay.js';
import { renderHints } from './glyphs.js';
import { WebPointer } from './webpointer.js';
import { optionsMenu } from './dialogs.js';
import { discordWeb } from '../discord.js';
import { t } from '../i18n.js';

const PARTITION = 'persist:discord-web';
const DISCORD_LOGIN = 'https://discord.com/login';
const DISCORD_ME = 'https://discord.com/channels/@me';
const IDLE_PARK_MS = 12000;

const PS5_SKIN_CSS = `
/* 3N Launcher PS5 Discord Theme */
:root,
html.theme-dark,
.theme-dark {
  --background-primary: #141923 !important;
  --background-secondary: #10141d !important;
  --background-secondary-alt: #0d1018 !important;
  --background-tertiary: #0b0e15 !important;
  --channeltextarea-background: #1d2433 !important;
  --background-floating: #181e2b !important;
  --bg-base-primary: #141923 !important;
  --bg-base-secondary: #10141d !important;
  --bg-base-tertiary: #0b0e15 !important;
  --bg-overlay-chat: #141923 !important;
  --bg-surface-raised: #1a2130 !important;
}
html, body, #app-mount {
  background: #141923 !important;
}
/* Hide intrusive desktop download / Nitro banners */
[class*="notice_"][class*="colorBrand"],
[class*="downloadApps"],
a[href*="/download"],
[aria-label*="Get Nitro" i],
[aria-label*="Obter Nitro" i],
[aria-label*="Download Apps" i],
[aria-label*="Baixar aplicativos" i] {
  display: none !important;
}
/* Subtle PS5 scrollbars */
::-webkit-scrollbar { width: 6px !important; height: 6px !important; }
::-webkit-scrollbar-thumb { background: rgba(255, 255, 255, 0.16) !important; border-radius: 99px !important; }
::-webkit-scrollbar-track { background: transparent !important; }
/* Clean chat-only mode when opened from a friend in Game Base */
html.ps5-dc-chat-only {
  --custom-app-top-bar-height: 0px !important;
  --guildbar-avatar-size: 0px !important;
}
/* Keep hidden elements mounted off-screen so Mute/Deafen/Disconnect & DM snapshots keep working */
html.ps5-dc-chat-only [data-ps5-hide="1"],
html.ps5-dc-chat-only nav[aria-label*="Server" i],
html.ps5-dc-chat-only nav[aria-label*="Servidor" i],
html.ps5-dc-chat-only [class*="guilds_"],
html.ps5-dc-chat-only [class*="sidebar_"],
html.ps5-dc-chat-only [class*="sidebarList_"],
html.ps5-dc-chat-only [class*="panels_"],
html.ps5-dc-chat-only [class*="bar_"]:has([class*="title_"]) {
  position: fixed !important;
  left: -10000px !important;
  top: 0 !important;
  width: 0 !important;
  height: 0 !important;
  min-width: 0 !important;
  max-width: 0 !important;
  overflow: hidden !important;
  opacity: 0 !important;
  pointer-events: none !important;
  margin: 0 !important;
  padding: 0 !important;
  border: 0 !important;
}
html.ps5-dc-chat-only [data-ps5-chat-parent="1"] {
  display: flex !important;
  grid-template-columns: 1fr !important;
  padding: 0 !important;
  margin: 0 !important;
  gap: 0 !important;
}
html.ps5-dc-chat-only [data-ps5-chat-outer="1"] {
  display: flex !important;
  flex-direction: column !important;
  grid-template-rows: 1fr !important;
  grid-template-columns: 1fr !important;
  padding: 0 !important;
  margin: 0 !important;
  gap: 0 !important;
}
html.ps5-dc-chat-only [data-ps5-chat-pane="1"] {
  flex: 1 1 100% !important;
  width: 100% !important;
  max-width: 100% !important;
  min-width: 0 !important;
  height: 100% !important;
  border-radius: 0 !important;
  border-left: 0 !important;
  border-top: 0 !important;
  margin: 0 !important;
}
html.ps5-dc-chat-only [class*="base_"] {
  left: 0 !important;
  inset-inline-start: 0 !important;
  top: 0 !important;
  grid-template-rows: 1fr !important;
  grid-template-columns: 1fr !important;
  padding-top: 0 !important;
}
html.ps5-dc-chat-only [class*="content_"] {
  min-width: 0 !important;
}
`;

let initialized = false;
let bgHost = null;
let guest = null; // <webview> element kept alive in #dcw-bg-host or active overlay
let guestFresh = false;
let activeOverlay = null; // { ctl, root, body, web, head, pointer, setChatOnly, syncHeader, close }
let parkTimer = 0;
let callPollTimer = 0;
let refreshInFlight = false;
let lastSnap = { signedIn: false, loading: false, user: null, friends: [], call: null, error: null };
let bgCallNotified = false;
let skinInjected = false;
let pendingClearCookies = false;

function ensureBgHost() {
  if (bgHost && bgHost.isConnected) return bgHost;
  bgHost = h('div', { class: 'dcw-bg-host', id: 'dcw-bg-host' });
  document.body.append(bgHost);
  return bgHost;
}

const safeAvatar = (u) =>
  typeof u === 'string' && /^https:\/\/(?:cdn\.discordapp\.com|media\.discordapp\.net)\//i.test(u) ? u : '';

function getUa() {
  return navigator.userAgent.replace(/ (?:Electron|ps5[\w-]*)\/\S+/gi, '');
}

function ensureGuest({ startUrl = DISCORD_ME, clearCookies = false } = {}) {
  if (guest && guest.isConnected && !clearCookies) return guest;
  if (guest) {
    try { guest.remove(); } catch {}
    try { guest.disposeGuest?.(); } catch {}
    guest = null;
    skinInjected = false;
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
  guestFresh = clearCookies;
  skinInjected = false;

  w.addEventListener('dom-ready', () => {
    if (guest !== w) return;
    w._ready = true;
    injectPs5Skin(w, !!(activeOverlay && activeOverlay.chatOnly)).catch(() => {});
    if (activeOverlay && activeOverlay.body) {
      activeOverlay.body.classList.remove('loading');
    }
    readAndPublish(w).catch(() => {});
  });
  w.addEventListener('did-start-navigation', (e) => {
    if (guest !== w || !e.isMainFrame || e.isInPlace) return;
    skinInjected = false;
    if (activeOverlay && activeOverlay.body) activeOverlay.body.classList.add('loading');
  });
  w.addEventListener('did-fail-load', (e) => {
    if (guest !== w || !e.isMainFrame) return;
    if (activeOverlay && activeOverlay.body) activeOverlay.body.classList.remove('loading');
  });
  w.addEventListener('close', () => {
    if (guest !== w) return;
    // Reopen cleanly on @me if Discord closes a popup frame.
    if (activeOverlay) activeOverlay.close();
  });

  host.prepend(w);
  return w;
}

function clearParkTimer() {
  clearTimeout(parkTimer);
  parkTimer = 0;
}

function stopCallPoll() {
  clearInterval(callPollTimer);
  callPollTimer = 0;
}

function startCallPoll() {
  if (callPollTimer) return;
  callPollTimer = setInterval(() => {
    if (!guest || !guest._ready || guest._parked) {
      stopCallPoll();
      return;
    }
    if (!lastSnap.call?.active && !activeOverlay) {
      stopCallPoll();
      schedulePark();
      return;
    }
    readAndPublish(guest).catch(() => {});
  }, 3000);
}

function schedulePark(ms = IDLE_PARK_MS) {
  clearParkTimer();
  if (!guest || !guest.isConnected || activeOverlay || lastSnap.call?.active) return;
  parkTimer = setTimeout(() => {
    parkTimer = 0;
    if (!guest || !guest.isConnected || activeOverlay || lastSnap.call?.active) return;
    guest.setParked?.(true).catch(() => {});
  }, ms);
}

async function ensureUnparked(web) {
  clearParkTimer();
  if (!web) return;
  if (web._parked) {
    await web.setParked?.(false).catch(() => {});
  }
}

const stripServerTag = (s) =>
  String(s || '')
    .replace(/\s*(?:Tag do servidor|Server Tag|Guild Tag)\s*:.*$/i, '')
    .replace(/\s+/g, ' ')
    .trim();

async function injectPs5Skin(web, chatOnly) {
  if (!web || !web._ready) return;
  const cssJson = JSON.stringify(PS5_SKIN_CSS);
  const flag = chatOnly ? 'true' : 'false';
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
      document.documentElement.classList.toggle('ps5-dc-chat-only', ${flag});

      if (!window.__ps5ModifiedEls) {
        window.__ps5ModifiedEls = new Set();
      }

      if (!window.__ps5SyncDiscordLayout) {
        const saveStyle = (el) => {
          if (!el || !el.style) return;
          if (!window.__ps5ModifiedEls.has(el)) {
            el.__ps5OrigStyle = el.getAttribute('style');
            window.__ps5ModifiedEls.add(el);
          }
        };

        const restoreAll = () => {
          for (const el of window.__ps5ModifiedEls) {
            if (!el) continue;
            if (el.__ps5OrigStyle === null || el.__ps5OrigStyle === undefined) {
              el.removeAttribute('style');
            } else {
              el.setAttribute('style', el.__ps5OrigStyle);
            }
          }
          window.__ps5ModifiedEls.clear();
          document.documentElement.style.removeProperty('--custom-app-top-bar-height');
        };

        const hideEl = (el) => {
          if (!el || el === document.body || el === document.documentElement) return;
          saveStyle(el);
          el.style.setProperty('position', 'fixed', 'important');
          el.style.setProperty('left', '-10000px', 'important');
          el.style.setProperty('top', '0', 'important');
          el.style.setProperty('width', '0', 'important');
          el.style.setProperty('height', '0', 'important');
          el.style.setProperty('min-width', '0', 'important');
          el.style.setProperty('max-width', '0', 'important');
          el.style.setProperty('overflow', 'hidden', 'important');
          el.style.setProperty('opacity', '0', 'important');
          el.style.setProperty('pointer-events', 'none', 'important');
          el.style.setProperty('margin', '0', 'important');
          el.style.setProperty('padding', '0', 'important');
          el.style.setProperty('border', '0', 'important');
        };

        const expandEl = (el, isParent) => {
          if (!el || el === document.body || el === document.documentElement) return;
          saveStyle(el);
          el.style.setProperty('width', '100%', 'important');
          el.style.setProperty('max-width', '100%', 'important');
          el.style.setProperty('min-width', '0', 'important');
          el.style.setProperty('height', '100%', 'important');
          el.style.setProperty('left', '0', 'important');
          el.style.setProperty('inset-inline-start', '0', 'important');
          el.style.setProperty('top', '0', 'important');
          el.style.setProperty('margin', '0', 'important');
          el.style.setProperty('padding', '0', 'important');
          el.style.setProperty('border-radius', '0', 'important');
          el.style.setProperty('border-left', '0', 'important');
          el.style.setProperty('border-top', '0', 'important');
          el.style.setProperty('flex', '1 1 100%', 'important');
          if (isParent) {
            el.style.setProperty('display', 'flex', 'important');
            el.style.setProperty('grid-template-columns', '1fr', 'important');
            el.style.setProperty('grid-template-rows', '1fr', 'important');
            el.style.setProperty('gap', '0', 'important');
          }
        };

        window.__ps5SyncDiscordLayout = () => {
          restoreAll();
          if (!document.documentElement.classList.contains('ps5-dc-chat-only')) return;

          document.documentElement.style.setProperty('--custom-app-top-bar-height', '0px', 'important');

          // 1. Anchor inside the active conversation pane.
          const chatAnchor = document.querySelector('ol[data-list-id="chat-messages"], [data-slate-editor="true"], div[role="textbox"], main');
          if (!chatAnchor) return;

          // 2. Anchor inside the DM / sidebar list.
          const sideAnchor = document.querySelector('a[href="/channels/@me"], a[href^="/channels/@me/"]');

          let chatPane = chatAnchor;
          let startNode = chatAnchor;
          let chatRect = null;

          if (sideAnchor && !chatAnchor.contains(sideAnchor) && !sideAnchor.contains(chatAnchor)) {
            const sideAnc = new Set();
            let s = sideAnchor;
            while (s && s !== document.documentElement) {
              sideAnc.add(s);
              s = s.parentElement;
            }
            // Lowest Common Ancestor of chatAnchor and sideAnchor.
            let node = chatAnchor;
            let lca = null;
            while (node && node.parentElement && node.parentElement !== document.documentElement) {
              if (sideAnc.has(node.parentElement)) {
                lca = node.parentElement;
                chatPane = node;
                break;
              }
              node = node.parentElement;
            }
            if (lca && chatPane) {
              // Capture real geometry BEFORE hiding siblings.
              chatRect = chatPane.getBoundingClientRect();
              for (const sib of Array.from(lca.children)) {
                if (sib === chatPane || sib.tagName === 'SCRIPT' || sib.tagName === 'STYLE') continue;
                hideEl(sib);
              }
              expandEl(lca, true);
              expandEl(chatPane, false);
              startNode = lca;
            }
          }

          if (!chatRect) {
            chatRect = chatPane.getBoundingClientRect();
          }

          // 3. Walk up from LCA (or chatAnchor) to document.body to remove outer server rails & top bar.
          let cur = startNode;
          for (let depth = 0; depth < 10 && cur && cur.parentElement && cur.parentElement !== document.body && cur.parentElement !== document.documentElement; depth++) {
            const parent = cur.parentElement;
            let hidAny = false;
            for (const sib of Array.from(parent.children)) {
              if (sib === cur || sib.tagName === 'SCRIPT' || sib.tagName === 'STYLE') continue;
              if (sib.contains && sib.contains(chatPane)) continue;
              const r = sib.getBoundingClientRect();
              if (r.width <= 0 || r.height <= 0) continue;
              const isLeftRail = r.right <= chatRect.left + 14 && r.width < 420;
              const isTopBar = r.bottom <= chatRect.top + 14 && r.height <= 88;
              if (isLeftRail || isTopBar) {
                hideEl(sib);
                hidAny = true;
              }
            }
            if (hidAny) {
              expandEl(parent, true);
              expandEl(cur, false);
            }
            cur = parent;
          }

          // 4. Hide the floating bottom-left user card ("rya3n Disponível") while keeping Mute/Deafen/Disconnect mounted.
          const muteBtn = Array.from(document.querySelectorAll('button[aria-label]')).find((b) => {
            const l = (b.getAttribute('aria-label') || '').trim();
            return /\\b(mute|unmute|silenciar|mutar|desativar\\s+[áa]udio|ativar\\s+microfone|reativar\\s+microfone)\\b/i.test(l) && !/(deafen|undeafen|ensurdecer|desensurdecer|server|servidor|channel|canal)/i.test(l);
          });
          if (muteBtn) {
            let card = null;
            let p = muteBtn;
            for (let i = 0; i < 8 && p && p !== document.body; i++) {
              if (p.contains && p.contains(chatAnchor)) break;
              const r = p.getBoundingClientRect();
              if (r.width > 0 && r.width < 440 && r.height > 0 && r.height < 160) {
                card = p;
              } else if (card) {
                break;
              }
              p = p.parentElement;
            }
            if (card) hideEl(card);
          }
          document.querySelectorAll('[class*="panels_"]').forEach((p) => {
            if (!p.contains(chatAnchor)) hideEl(p);
          });
        };
      }

      window.__ps5SyncDiscordLayout();

      if (!window.__ps5DiscordObs) {
        let t = 0;
        const obs = new MutationObserver(() => {
          if (!document.documentElement.classList.contains('ps5-dc-chat-only')) return;
          clearTimeout(t);
          t = setTimeout(() => {
            try { window.__ps5SyncDiscordLayout(); } catch {}
          }, 100);
        });
        obs.observe(document.documentElement, { childList: true, subtree: true });
        window.__ps5DiscordObs = obs;
      }
      return true;
    } catch { return false; }
  })()`).catch(() => {});
  skinInjected = true;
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
      // Detect current user from bottom-left panels area containing Mute/Deafen buttons.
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

      const pickStatus = (el) => {
        const hay = [
          el.getAttribute('aria-label') || '',
          ...Array.from(el.querySelectorAll('[aria-label]')).map((x) => x.getAttribute('aria-label') || ''),
        ].join(' ').toLowerCase();
        if (/do not disturb|não perturbe|nao perturbe|ocupado|\\bdnd\\b/.test(hay)) return 'dnd';
        if (/idle|ausente|away/.test(hay)) return 'idle';
        if (/online|disponível|disponivel|streaming|transmitindo/.test(hay)) return 'online';
        if (/offline|invisible|invisível|invisivel|desconectado/.test(hay)) return 'offline';
        const rect = el.querySelector('svg rect[fill], svg circle[fill]');
        if (rect) {
          const fill = (rect.getAttribute('fill') || '').toLowerCase();
          if (fill.includes('23a55a') || fill.includes('3ba55c') || fill.includes('43b581') || fill.includes('593695')) return 'online';
          if (fill.includes('f0b232') || fill.includes('faa61a')) return 'idle';
          if (fill.includes('f23f43') || fill.includes('ed4245') || fill.includes('f04747')) return 'dnd';
        }
        return 'offline';
      };

      const cleanName = (el) => {
        if (!el) return '';
        const clone = el.cloneNode(true);
        clone.querySelectorAll('[class*="clanTag"],[class*="guildTag"],[class*="chiplet"],[class*="badge"],[class*="visuallyHidden"],[class*="srOnly"],img,svg').forEach((n) => n.remove());
        return (clone.textContent || '')
          .replace(/\\s*(?:Tag do servidor|Server Tag|Guild Tag)\\s*:.*$/i, '')
          .replace(/\\s+/g, ' ')
          .trim();
      };

      const seen = new Set();
      const friends = [];
      const links = document.querySelectorAll('a[href^="/channels/@me/"]');
      for (const a of links) {
        const href = a.getAttribute('href') || '';
        const m = href.match(/^\\/channels\\/@me\\/(\\d{15,22})(?:$|[/?#])/);
        if (!m || seen.has(m[1])) continue;
        seen.add(m[1]);
        const av = a.querySelector('img[src*="cdn.discordapp.com/"], img[src*="media.discordapp.net/"]');
        const nameEl = a.querySelector('[class*="name_"], [class*="overflow_"], [class*="username"]');
        let name = cleanName(nameEl);
        if (!name) {
          const leaf = Array.from(a.querySelectorAll('div, span')).find((el) => !el.children.length && (el.textContent || '').trim());
          name = cleanName(leaf);
        }
        if (!name) continue;
        const subEl = a.querySelector('[class*="subText_"], [class*="activity_"]');
        const activity = subEl ? (subEl.textContent || '').trim().slice(0, 100) : '';
        const row = a.closest('li') || a.parentElement;
        const unread = !!(a.querySelector('[class*="unread_"], [class*="numberBadge_"]') || (row && row.querySelector('[class*="unread_"]')));
        friends.push({
          id: m[1],
          channelId: m[1],
          name: name.slice(0, 80),
          avatar: (av && (av.currentSrc || av.src)) || '',
          status: pickStatus(a),
          activity,
          unread,
        });
        if (friends.length >= 80) break;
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
        let title = chLink ? (chLink.textContent || '').trim() : '';
        if (!title) {
          const mCur = path.match(/\\/channels\\/@me\\/(\\d{15,22})/);
          if (mCur) {
            const f = friends.find((x) => x.channelId === mCur[1]);
            if (f) title = f.name;
          }
        }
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
        friends,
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
    clearParkTimer();
    if (!activeOverlay) startCallPoll();
  } else if (!activeOverlay) {
    bgCallNotified = false;
    stopCallPoll();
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
    } else if (kind === 'call') {
      const toolbarBtns = Array.from(document.querySelectorAll('[class*="toolbar_"] button[aria-label], [class*="toolbar_"] [role="button"][aria-label]'));
      const pool = toolbarBtns.length ? [...toolbarBtns, ...btns] : btns;
      target = pool.find((b) => {
        const l = (b.getAttribute('aria-label') || '').trim();
        return /(start\\s+voice\\s+call|iniciar\\s+chamada\\s+de\\s+voz|come[çc]ar\\s+chamada\\s+de\\s+voz|chamada\\s+de\\s+voz|voice\\s+call|^\\s*ligar\\s*$)/i.test(l) && !/(video|v[íi]deo|join|entrar|leave|sair|end|encerrar)/i.test(l);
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

async function navigateInPlace(web, channelId) {
  if (!channelId || !/^\d{15,22}$/.test(channelId)) return;
  const targetPath = `/channels/@me/${channelId}`;
  // Never force a full reload if a voice call is active — always click the SPA link!
  const clicked = await web.executeJavaScript(`(() => {
    try {
      const target = ${JSON.stringify(targetPath)};
      if (location.pathname === target) return true;
      const a = document.querySelector('a[href="' + target + '"]');
      if (a) { a.click(); return true; }
      history.pushState({}, '', target);
      window.dispatchEvent(new PopStateEvent('popstate'));
      return true;
    } catch { return false; }
  })()`).catch(() => false);
  if (!clicked && !lastSnap.call?.active) {
    web.loadURL(`https://discord.com${targetPath}`).catch(() => {});
  }
}

async function runWebAction(cmd) {
  if (!cmd || !cmd.action) return;
  const act = cmd.action;
  if (act === 'refresh') {
    return refreshDiscordWeb();
  }
  if (!guest || !guest._ready) {
    if (!state.settings.discordWebConnected) return;
    const w = ensureGuest({ startUrl: DISCORD_ME });
    await waitReady(w);
  }
  await ensureUnparked(guest);
  if (act === 'call' && cmd.channelId) {
    await navigateInPlace(guest, cmd.channelId);
    await new Promise((r) => setTimeout(r, 450));
  }
  await clickControl(guest, act);
  if (!activeOverlay && !lastSnap.call?.active) {
    schedulePark();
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
    if (!activeOverlay && !lastSnap.call?.active) schedulePark();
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
      // Keep voice call WebView2 unparked & hidden so WebRTC audio continues uninterrupted.
      startCallPoll();
      return;
    }
    clearParkTimer();
    guest.setParked?.(true).catch(() => {});
  });
}

export function signInDiscordWeb({ fresh = false } = {}) {
  if (activeOverlay) {
    activeOverlay.close();
  }
  const wipe = fresh || pendingClearCookies || !state.settings.discordWebConnected;
  pendingClearCookies = false;
  return new Promise((resolve) => {
    clearParkTimer();
    const w = ensureGuest({ startUrl: DISCORD_LOGIN, clearCookies: wipe });
    if (!wipe) {
      ensureUnparked(w).catch(() => {});
    }

    const titleEl = h('span', { class: 'dcw-title', text: t('Sign In to Discord') });
    const subEl = h('span', { class: 'dcw-sub', text: t('Scan the QR code with Discord on your phone or sign in below.') });
    const head = h(
      'header',
      { class: 'dcw-head dcw-head-login' },
      h('div', { class: 'dcw-peer' }, h('span', { class: 'dcw-badge', html: icon('discord') }), h('div', { class: 'dcw-meta' }, titleEl, subEl))
    );
    const body = h('div', { class: 'psb-body dcw-body loading' }, h('div', { class: 'su-web-load', html: '<span class="spinner"></span>' }));
    // Synchronously reparent <webview> into the modal so bridge.js never destroys it.
    body.prepend(w);
    injectPs5Skin(w, false).catch(() => {});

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
            body: snap.user ? t('Signed in as {name}', { name: snap.user.name }) : t('Friends and voice chat are now in Social › Discord.'),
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
          if (guest === w) {
            ensureBgHost().prepend(w);
            w.blur();
          }
          if (activeOverlay && activeOverlay.ctl === ctl) activeOverlay = null;
          schedulePark();
          resolve(false);
        },
      }
    );

    activeOverlay = { ctl, root, body, web: w, head, pointer, chatOnly: false, syncHeader: () => {}, close: () => finish(false) };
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
      if (guest === w) {
        ensureBgHost().prepend(w);
        w.blur();
      }
      if (activeOverlay && activeOverlay.ctl === ctl) activeOverlay = null;
      ctl.close();
      if (!ok && !lastSnap.signedIn && !lastSnap.call?.active) schedulePark(4000);
      else schedulePark();
      resolve(ok);
    }
  });
}

export async function openDiscordChat(target = {}) {
  if (activeOverlay) {
    activeOverlay.close();
  }
  clearParkTimer();
  const w = ensureGuest({ startUrl: target.channelId ? `https://discord.com/channels/@me/${target.channelId}` : DISCORD_ME });
  await ensureUnparked(w);

  let chatOnly = !target.fullMode;
  let zoom = 1;
  let closed = false;
  let snapPoll = 0;

  const avEl = h('div', { class: 'dcw-av' });
  const nameEl = h('span', { class: 'dcw-title dcw-name' });
  const subEl = h('span', { class: 'dcw-sub' });
  const callBtn = h('button', { class: 'dcw-btn dcw-call fx', title: t('Voice Call') });
  const muteBtn = h('button', { class: 'dcw-btn fx', title: t('Mute') });
  const deafBtn = h('button', { class: 'dcw-btn fx', title: t('Deafen') });
  const layoutBtn = h('button', { class: 'dcw-btn fx', title: t('Show Servers') });

  const head = h(
    'header',
    { class: 'dcw-head' },
    h('div', { class: 'dcw-peer' }, avEl, h('div', { class: 'dcw-meta' }, nameEl, subEl)),
    h('div', { class: 'dcw-actions' }, callBtn, muteBtn, deafBtn, layoutBtn)
  );

  const body = h('div', { class: 'psb-body dcw-body loading' }, h('div', { class: 'su-web-load', html: '<span class="spinner"></span>' }));
  // Synchronous reparent from #dcw-bg-host keeps the live WebView2 & WebRTC call intact.
  body.prepend(w);
  if (w._ready) body.classList.remove('loading');

  const frame = h('div', { class: `psb-frame dcw-frame${chatOnly ? ' dcw-chat-only' : ''}` }, head, body);
  const hints = h('div', { class: 'psb-hints' });
  renderHints(hints, [
    ['y', 'Voice Call'],
    ['zoom', 'Zoom'],
    ['options', 'Options'],
    ['back', 'Close'],
  ]);
  const stage = h('div', { class: 'psb-stage dcw-stage' }, frame, hints);
  const root = h('div', { class: 'overlay psb-overlay dcw-overlay' }, stage);

  const pointer = new WebPointer(body, { getWeb: () => w, onWake: () => pointer.show() });

  const syncHeader = () => {
    const cur = discordWeb.state || lastSnap;
    const call = cur && cur.call && cur.call.active ? cur.call : null;
    const rawTitle = target.fullMode ? 'Discord' : (target.name || (call && call.title) || 'Discord');
    const title = target.fullMode ? 'Discord' : (stripServerTag(rawTitle) || rawTitle);
    nameEl.textContent = title;

    if (target.fullMode) {
      avEl.innerHTML = `<span class="dcw-badge">${icon('discord')}</span>`;
    } else {
      const avUrl = safeAvatar(target.avatar);
      const dot = target.status && target.status !== 'offline' ? `<i class="gb-status ${escapeHtml(target.status)}"></i>` : '';
      avEl.innerHTML = `${avUrl ? `<img src="${escapeHtml(avUrl)}" alt="">` : `<span class="dcw-init">${escapeHtml(title.charAt(0).toUpperCase())}</span>`}${dot}`;
    }

    if (call) {
      subEl.textContent = call.deafened ? t('In voice call · Deafened') : call.muted ? t('In voice call · Muted') : t('In voice call · {name}', { name: call.title || title });
      subEl.classList.add('live');
      callBtn.innerHTML = `${icon('phoneOff')}<span>${escapeHtml(t('Leave'))}</span>`;
      callBtn.className = 'dcw-btn dcw-call live fx';
    } else {
      subEl.textContent = t(target.fullMode ? 'Messages and Voice Channels' : 'Direct Message');
      subEl.classList.remove('live');
      callBtn.innerHTML = `${icon('phoneCall')}<span>${escapeHtml(t('Call'))}</span>`;
      callBtn.className = 'dcw-btn dcw-call fx';
    }

    const muted = !!(call && call.muted);
    const deafened = !!(call && call.deafened);
    muteBtn.innerHTML = icon(muted ? 'micOff' : 'mic');
    muteBtn.classList.toggle('danger', muted);
    muteBtn.style.display = call ? '' : 'none';
    deafBtn.innerHTML = icon(deafened ? 'headphonesOff' : 'headphones');
    deafBtn.classList.toggle('danger', deafened);
    deafBtn.style.display = call ? '' : 'none';

    layoutBtn.innerHTML = icon(chatOnly ? 'friendsCard' : 'chat');
    layoutBtn.title = t(chatOnly ? 'Show Servers' : 'Chat Only');
  };

  const toggleChatOnly = () => {
    chatOnly = !chatOnly;
    frame.classList.toggle('dcw-chat-only', chatOnly);
    if (activeOverlay) activeOverlay.chatOnly = chatOnly;
    injectPs5Skin(w, chatOnly).catch(() => {});
    syncHeader();
    sfx.select();
  };

  const toggleCall = () => {
    sfx.select();
    if (lastSnap.call?.active) clickControl(w, 'leave');
    else clickControl(w, 'call');
  };

  const applyZoom = (next) => {
    zoom = clamp(Math.round(next * 100) / 100, 0.75, 1.5);
    try { w.setZoomFactor(zoom); } catch {}
  };

  callBtn.addEventListener('click', toggleCall);
  muteBtn.addEventListener('click', () => (sfx.select(), clickControl(w, 'mute')));
  deafBtn.addEventListener('click', () => (sfx.select(), clickControl(w, 'deaf')));
  layoutBtn.addEventListener('click', toggleChatOnly);
  root.addEventListener('mousedown', (e) => {
    if (e.target === root || e.target === stage) {
      e.preventDefault();
      finish();
    }
  });

  const openMenu = async () => {
    const call = lastSnap.call?.active;
    const items = [
      call ? { id: 'leave', label: 'Leave Call', icon: 'phoneOff', danger: true } : { id: 'call', label: 'Start Voice Call', icon: 'phoneCall' },
      call ? { id: 'mute', label: lastSnap.call.muted ? 'Unmute' : 'Mute', icon: lastSnap.call.muted ? 'mic' : 'micOff' } : null,
      call ? { id: 'deaf', label: lastSnap.call.deafened ? 'Undeafen' : 'Deafen', icon: lastSnap.call.deafened ? 'headphones' : 'headphonesOff' } : null,
      { id: 'layout', label: chatOnly ? 'Show Servers' : 'Chat Only', icon: 'friendsCard' },
      { id: 'reload', label: 'Reload', icon: 'refresh' },
      { id: 'close', label: 'Close', icon: 'close' },
    ].filter(Boolean);
    const choice = await optionsMenu({ title: nameEl.textContent || 'Discord', anchor: head, items });
    if (!choice || closed) return;
    if (choice.id === 'call' || choice.id === 'leave' || choice.id === 'mute' || choice.id === 'deaf') clickControl(w, choice.id);
    else if (choice.id === 'layout') toggleChatOnly();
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
      } else if (action === 'y') {
        toggleCall();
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
    {
      dimApp: true,
      onClose: cleanup,
    }
  );

  activeOverlay = { ctl, root, body, web: w, head, pointer, chatOnly, syncHeader, close: finish };
  syncHeader();
  sfx.open();

  const syncLayoutSoon = () => {
    setTimeout(() => !closed && guest === w && w._ready && injectPs5Skin(w, chatOnly).catch(() => {}), 200);
    setTimeout(() => !closed && guest === w && w._ready && injectPs5Skin(w, chatOnly).catch(() => {}), 800);
  };

  if (w._ready) {
    injectPs5Skin(w, chatOnly).catch(() => {});
    if (target.channelId) await navigateInPlace(w, target.channelId);
    syncLayoutSoon();
    readAndPublish(w).catch(() => {});
    if (!target.fullMode) w.focus?.();
  } else {
    waitReady(w).then(async (ok) => {
      if (!ok || closed) return;
      await injectPs5Skin(w, chatOnly).catch(() => {});
      if (target.channelId) await navigateInPlace(w, target.channelId);
      syncLayoutSoon();
      readAndPublish(w).catch(() => {});
      if (!target.fullMode) w.focus?.();
    });
  }

  snapPoll = setInterval(() => {
    if (closed || guest !== w || !w._ready) return;
    if (chatOnly) {
      w.executeJavaScript('try { window.__ps5SyncDiscordLayout?.(); } catch {}').catch(() => {});
    }
    readAndPublish(w).catch(() => {});
  }, 2500);

  function cleanup() {
    if (closed) return;
    closed = true;
    clearInterval(snapPoll);
    pointer.destroy();
    if (guest === w) {
      // Remove chat-only skin so background DM list stays hydrated.
      injectPs5Skin(w, false).catch(() => {});
      ensureBgHost().prepend(w);
      w.blur();
    }
    if (activeOverlay && activeOverlay.ctl === ctl) activeOverlay = null;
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
      schedulePark();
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
  clearParkTimer();
  stopCallPoll();
  bgCallNotified = false;
  if (guest) {
    try { guest.remove(); } catch {}
    try { guest.disposeGuest?.(); } catch {}
    guest = null;
    skinInjected = false;
  }
  lastSnap = { signedIn: false, loading: false, user: null, friends: [], call: null, error: null };
  await setSetting('discordWebConnected', false).catch(() => {});
  await api.discordWebPublish(lastSnap).catch(() => {});
  pendingClearCookies = true;
}
