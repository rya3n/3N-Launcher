// Shared metadata, thematic hero art, and actions for cloud gaming apps
// (Xbox Cloud Gaming & GeForce NOW). Keep free of #hero-bg or ExploreHub
// imports so overlay.html can load it cleanly via quickmenu.js.

import { h, sleep } from '../util.js';
import { icon } from '../icons.js';
import { api, on, isCloudRunning, pushNotification } from '../state.js';
import { sfx } from '../sound.js';
import { mountOverlay } from './overlay.js';
import { confirmDialog, optionsMenu } from './dialogs.js';
import { t } from '../i18n.js';

export const CLOUD_APPS = {
  xcloud: {
    title: 'Xbox Cloud Gaming',
    desc: 'Play Xbox Game Pass titles in the cloud in full screen with full controller support.',
  },
  geforcenow: {
    title: 'GeForce NOW',
    desc: 'Stream your PC games from the cloud in full screen. Uses the native app if installed, or opens in app mode.',
  },
};

const heroCache = new Map();

function encodeSvg(svg) {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

export function cloudHeroUrl(kind) {
  if (heroCache.has(kind)) return heroCache.get(kind);
  let svg = '';
  if (kind === 'xcloud') {
    svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1920 1080" width="1920" height="1080">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#030b07"/>
      <stop offset="48%" stop-color="#071f14"/>
      <stop offset="100%" stop-color="#0c3b23"/>
    </linearGradient>
    <radialGradient id="g1" cx="76%" cy="38%" r="48%">
      <stop offset="0%" stop-color="#22c55e" stop-opacity="0.48"/>
      <stop offset="45%" stop-color="#107c10" stop-opacity="0.24"/>
      <stop offset="100%" stop-color="#030b07" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="g2" cx="28%" cy="88%" r="44%">
      <stop offset="0%" stop-color="#107c10" stop-opacity="0.26"/>
      <stop offset="100%" stop-color="#030b07" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="g3" cx="84%" cy="16%" r="30%">
      <stop offset="0%" stop-color="#86efac" stop-opacity="0.22"/>
      <stop offset="100%" stop-color="#030b07" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="beam" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#4ade80" stop-opacity="0.16"/>
      <stop offset="60%" stop-color="#107c10" stop-opacity="0.04"/>
      <stop offset="100%" stop-color="#107c10" stop-opacity="0"/>
    </linearGradient>
    <linearGradient id="sphere" x1="0.2" y1="0.1" x2="0.85" y2="0.9">
      <stop offset="0%" stop-color="#4ade80" stop-opacity="0.22"/>
      <stop offset="55%" stop-color="#107c10" stop-opacity="0.10"/>
      <stop offset="100%" stop-color="#052e16" stop-opacity="0.02"/>
    </linearGradient>
    <pattern id="grid" width="80" height="80" patternUnits="userSpaceOnUse">
      <path d="M80 0H0V80" fill="none" stroke="#4ade80" stroke-opacity="0.045" stroke-width="1"/>
    </pattern>
  </defs>
  <rect width="1920" height="1080" fill="url(#bg)"/>
  <rect width="1920" height="1080" fill="url(#grid)"/>
  <rect width="1920" height="1080" fill="url(#g1)"/>
  <rect width="1920" height="1080" fill="url(#g2)"/>
  <rect width="1920" height="1080" fill="url(#g3)"/>
  <g transform="rotate(-14 1280 540)">
    <rect x="980" y="-120" width="240" height="1400" fill="url(#beam)"/>
    <rect x="1310" y="-120" width="110" height="1400" fill="url(#beam)" opacity="0.65"/>
  </g>
  <g transform="translate(1410 470)">
    <circle r="330" fill="url(#sphere)" stroke="#4ade80" stroke-opacity="0.14" stroke-width="2"/>
    <circle r="245" fill="none" stroke="#86efac" stroke-opacity="0.09" stroke-width="1.5"/>
    <circle r="158" fill="none" stroke="#4ade80" stroke-opacity="0.07" stroke-width="1"/>
    <path d="M-210 -155 C-90 -245 90 -245 210 -155 C85 -65 -85 -65 -210 -155Z" fill="#4ade80" fill-opacity="0.05"/>
    <path d="M-195 -135 Q0 -15 185 160" fill="none" stroke="#86efac" stroke-opacity="0.22" stroke-width="18" stroke-linecap="round"/>
    <path d="M195 -135 Q0 -15 -185 160" fill="none" stroke="#86efac" stroke-opacity="0.22" stroke-width="18" stroke-linecap="round"/>
  </g>
  <g fill="#86efac" opacity="0.32">
    <circle cx="1130" cy="210" r="3"/>
    <circle cx="1690" cy="290" r="2.5"/>
    <circle cx="1520" cy="820" r="3"/>
    <circle cx="1010" cy="760" r="2"/>
    <circle cx="1790" cy="640" r="2"/>
  </g>
</svg>`;
  } else if (kind === 'geforcenow') {
    svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1920 1080" width="1920" height="1080">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#050805"/>
      <stop offset="50%" stop-color="#0d1a08"/>
      <stop offset="100%" stop-color="#193307"/>
    </linearGradient>
    <radialGradient id="g1" cx="78%" cy="40%" r="48%">
      <stop offset="0%" stop-color="#76b900" stop-opacity="0.50"/>
      <stop offset="46%" stop-color="#4d7c0f" stop-opacity="0.24"/>
      <stop offset="100%" stop-color="#050805" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="g2" cx="22%" cy="90%" r="42%">
      <stop offset="0%" stop-color="#65a30d" stop-opacity="0.24"/>
      <stop offset="100%" stop-color="#050805" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="g3" cx="64%" cy="14%" r="30%">
      <stop offset="0%" stop-color="#bef264" stop-opacity="0.18"/>
      <stop offset="100%" stop-color="#050805" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="ribbon" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0%" stop-color="#76b900" stop-opacity="0"/>
      <stop offset="50%" stop-color="#a3e635" stop-opacity="0.22"/>
      <stop offset="100%" stop-color="#76b900" stop-opacity="0.02"/>
    </linearGradient>
    <linearGradient id="shard" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#a3e635" stop-opacity="0.16"/>
      <stop offset="100%" stop-color="#365314" stop-opacity="0.02"/>
    </linearGradient>
  </defs>
  <rect width="1920" height="1080" fill="url(#bg)"/>
  <rect width="1920" height="1080" fill="url(#g1)"/>
  <rect width="1920" height="1080" fill="url(#g2)"/>
  <rect width="1920" height="1080" fill="url(#g3)"/>
  <g stroke="#76b900" stroke-opacity="0.065" stroke-width="1.2">
    <line x1="720" y1="1080" x2="1120" y2="540"/>
    <line x1="940" y1="1080" x2="1240" y2="540"/>
    <line x1="1160" y1="1080" x2="1360" y2="540"/>
    <line x1="1380" y1="1080" x2="1480" y2="540"/>
    <line x1="1600" y1="1080" x2="1600" y2="540"/>
    <line x1="1820" y1="1080" x2="1720" y2="540"/>
    <line x1="600" y1="680" x2="1920" y2="680"/>
    <line x1="520" y1="760" x2="1920" y2="760"/>
    <line x1="420" y1="860" x2="1920" y2="860"/>
    <line x1="300" y1="980" x2="1920" y2="980"/>
  </g>
  <g transform="skewX(-22)">
    <polygon points="1240,0 1440,0 1120,1080 920,1080" fill="url(#shard)"/>
    <polygon points="1540,0 1820,0 1500,1080 1220,1080" fill="url(#shard)" opacity="0.72"/>
  </g>
  <path d="M520 540 C860 390 1240 240 1920 200" fill="none" stroke="url(#ribbon)" stroke-width="56"/>
  <path d="M680 610 C1020 470 1380 350 1920 330" fill="none" stroke="url(#ribbon)" stroke-width="26" opacity="0.8"/>
  <g transform="translate(1430 430)" fill="none" stroke="#a3e635">
    <path d="M-230 20 C-170 -115 -30 -185 110 -140 C190 -114 245 -50 260 25" stroke-opacity="0.22" stroke-width="14" stroke-linecap="round"/>
    <path d="M-155 45 C-110 -50 -10 -95 85 -62 C140 -43 175 2 185 52" stroke-opacity="0.18" stroke-width="12" stroke-linecap="round"/>
    <path d="M-78 66 C-50 10 5 -12 52 6 C80 17 98 42 104 70" stroke-opacity="0.14" stroke-width="10" stroke-linecap="round"/>
  </g>
  <g fill="#bef264" opacity="0.34">
    <circle cx="1180" cy="230" r="3"/>
    <circle cx="1640" cy="180" r="2.5"/>
    <circle cx="1760" cy="520" r="2.5"/>
    <circle cx="1090" cy="640" r="2"/>
  </g>
</svg>`;
  }
  const url = svg ? encodeSvg(svg) : null;
  heroCache.set(kind, url);
  return url;
}

let cloudLaunching = false;

export async function continueCloudApp(kind) {
  const info = CLOUD_APPS[kind];
  if (!info) return false;
  let ok = false;
  try {
    ok = !!(await api.cloudFocus(kind));
  } catch {}
  if (!ok) {
    sfx.error();
    pushNotification({
      error: true,
      title: t(info.title),
      body: t('Can’t switch to {name}.', { name: info.title }),
      icon: 'info',
      kind: 'system',
    });
  }
  return ok;
}

export async function closeCloudApp(kind, { confirm = true } = {}) {
  const info = CLOUD_APPS[kind];
  if (!info) return false;
  if (confirm) {
    const ok = await confirmDialog({
      title: t('Close {name}?', { name: info.title }),
      message: 'You’ll lose any unsaved progress.',
      confirmLabel: 'Close App',
      danger: true,
    });
    if (!ok) return false;
  }
  try {
    return !!(await api.cloudClose(kind));
  } catch {
    return false;
  }
}

export async function launchCloudApp(kind, mode = 'fullscreen', { from = null } = {}) {
  const info = CLOUD_APPS[kind];
  if (!info || cloudLaunching) return;
  if (mode === 'fullscreen' && isCloudRunning(kind)) {
    sfx.select();
    await continueCloudApp(kind);
    return;
  }
  cloudLaunching = true;
  sfx.launch();
  const app = document.getElementById('app');
  const el = h(
    'div',
    { class: 'overlay launch-overlay cloud-launch' },
    h('div', { class: `launch-bg cloud-bg-${kind}` }),
    h('div', { class: 'launch-shade' }),
    h(
      'div',
      { class: 'launch-center' },
      h('div', { class: 'launch-cloud-icon', html: icon(kind) }),
      h('div', { class: 'launch-title', text: t(info.title) }),
      h('div', { class: 'launch-status' }, h('div', { class: 'spinner' }), h('span', { text: t('Starting…') }))
    )
  );
  const r = from instanceof Element && from.isConnected ? from.getBoundingClientRect() : null;
  el.style.setProperty('--lx', `${r && r.width ? r.left + r.width / 2 : window.innerWidth / 2}px`);
  el.style.setProperty('--ly', `${r && r.height ? r.top + r.height / 2 : window.innerHeight / 2}px`);
  if (app) app.classList.add('launching');
  const ctl = mountOverlay(el, () => true, { closeDelay: 700 });
  const startedAt = performance.now();
  let blurResolve;
  let blurredOnce = false;
  const blurredP = new Promise((res) => (blurResolve = res));
  const offWin = on('window', (w) => {
    if (w && w.focused === false && !blurredOnce) {
      blurredOnce = true;
      blurResolve();
    }
  });
  let launchOk = false;
  try {
    await sleep(450);
    await api.cloudLaunch(kind, mode);
    launchOk = true;
    const minLeft = Math.max(0, 850 - (performance.now() - startedAt));
    if (minLeft > 0) await sleep(minLeft);
    const maxLeft = Math.max(0, 1800 - (performance.now() - startedAt));
    if (!blurredOnce && maxLeft > 0) await Promise.race([blurredP, sleep(maxLeft)]);
  } catch (err) {
    sfx.error();
    pushNotification({
      error: true,
      title: t('Couldn’t open {name}', { name: info.title }),
      body: String((err && err.message) || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''),
      icon: 'info',
      kind: 'system',
    });
  } finally {
    offWin();
    if (app) app.classList.remove('launching');
    ctl.close();
    if (!launchOk) await sleep(0);
    cloudLaunching = false;
  }
}

export function cloudAppOptions(kind, anchor) {
  const info = CLOUD_APPS[kind];
  if (!info) return;
  const running = isCloudRunning(kind);
  const items = running
    ? [
        { label: 'Return to App', icon: 'play', run: () => continueCloudApp(kind) },
        { label: 'Close App', icon: 'close', danger: true, run: () => closeCloudApp(kind) },
        { label: 'Open in Browser', icon: 'external', run: () => launchCloudApp(kind, 'browser', { from: anchor }) },
      ]
    : [
        { label: 'Open in Full Screen', icon: 'maximize', run: () => launchCloudApp(kind, 'fullscreen', { from: anchor }) },
        { label: 'Open in Browser', icon: 'external', run: () => launchCloudApp(kind, 'browser', { from: anchor }) },
      ];
  optionsMenu({
    title: info.title,
    anchor,
    items,
  });
}
