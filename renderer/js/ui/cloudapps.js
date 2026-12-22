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

const CLOUD_HERO = {
  xcloud: 'media/cloud/xcloud-hero.jpg',
  geforcenow: 'media/cloud/geforcenow-hero.jpg',
};

export function cloudHeroUrl(kind) {
  return CLOUD_HERO[kind] || null;
}

export function cloudLogoEl(kind) {
  const info = CLOUD_APPS[kind];
  if (!info) return h('div', { class: 'hub-title big' });
  return h(
    'div',
    { class: `cloud-hub-logo cloud-hub-${kind}` },
    h('div', { class: 'cloud-brand-mark', html: icon(kind) }),
    h('div', { class: 'cloud-brand-text', text: t(info.title) })
  );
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
