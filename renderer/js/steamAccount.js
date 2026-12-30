// SPDX-License-Identifier: AGPL-3.0-only
// Simple 1-click Steam sign-in for Settings › Users and Accounts › Steam.
// Signing in to Steam automatically applies the Steam profile picture to the
// active 3N Launcher profile (Epic and Xbox never change the profile photo).

import { api, state, emit, refreshInfo, refreshSteamView, pushNotification } from './state.js';
import { confirmDialog, infoDialog } from './ui/dialogs.js';
import { steamLoginPage } from './ui/weblogin.js';
import { linkSteam, checkSteamAccount } from './views/profileSettings.js';
import { t } from './i18n.js';

const clean = (err) => String((err && err.message) || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, '');

let busy = false;

function currentSteamAccount() {
  if (state.settings.steamSignedOut) return null;
  const web = state.settings.steamWebAccount;
  if (web && web.steamId64) {
    return { steamId64: web.steamId64, persona: web.persona || 'Steam', source: 'web' };
  }
  const linkedId = state.settings.profileSteamId64;
  if (linkedId) {
    const found = state.steamView?.accounts?.find((a) => a.id === linkedId);
    return { steamId64: linkedId, persona: found?.name || state.info.steam?.persona || 'Steam', source: 'local' };
  }
  if (state.info.steam) {
    return {
      steamId64: state.info.steam.steamId64 || '',
      persona: state.info.steam.persona || 'Steam',
      source: 'local',
    };
  }
  return null;
}

export async function steamSignIn({ switchAccount = false } = {}) {
  if (busy) return false;
  const res = await steamLoginPage({ fresh: true, switchAccount });
  if (!res) return false;
  busy = true;
  emit('steamaccount');
  try {
    const out = await api.steamWebLogin(res);
    await Promise.allSettled([refreshInfo(), refreshSteamView()]);
    pushNotification({
      title: t('Signed in to Steam as {name}', { name: out?.persona || res.persona || 'Steam' }),
      body: out?.avatarImage
        ? t('Your Steam profile picture was applied.')
        : t('Your Steam account is now connected.'),
      icon: 'steam',
      kind: 'system',
    });
    return true;
  } catch (err) {
    pushNotification({
      error: true,
      title: 'Can’t sign in to Steam',
      body: clean(err),
      icon: 'info',
      kind: 'system',
      template: 'A',
    });
    return false;
  } finally {
    busy = false;
    emit('steamaccount');
  }
}

export async function steamSyncAvatar() {
  if (busy) return false;
  busy = true;
  emit('steamaccount');
  try {
    await api.steamSyncAvatar();
    pushNotification({
      title: t('Steam'),
      body: t('Your Steam profile picture was applied.'),
      icon: 'steam',
      kind: 'system',
    });
    return true;
  } catch (err) {
    pushNotification({
      error: true,
      title: t('Steam'),
      body: clean(err),
      icon: 'info',
      kind: 'system',
      template: 'A',
    });
    return false;
  } finally {
    busy = false;
    emit('steamaccount');
  }
}

export async function steamSignOut() {
  const ok = await confirmDialog({
    title: 'Sign out of Steam?',
    message: 'Your Steam account will be disconnected from this profile and any synced Steam profile picture will be cleared.',
    confirmLabel: 'Sign Out',
    danger: true,
  });
  if (!ok) return false;
  try {
    await api.steamWebLogout();
    await Promise.allSettled([refreshInfo(), refreshSteamView()]);
    emit('steamaccount');
    return true;
  } catch (err) {
    pushNotification({
      error: true,
      title: 'Can’t sign out of Steam',
      body: clean(err),
      icon: 'info',
      kind: 'system',
      template: 'A',
    });
    return false;
  }
}

async function syncOwnedSteamGames() {
  if (
    !(await confirmDialog({
      title: 'Refresh Steam Library',
      message: 'Use your Steam Friends Web API key to fetch games owned by the linked account. Games used locally, including shared games, stay visible.',
      confirmLabel: 'Refresh',
    }))
  ) {
    return;
  }
  try {
    await refreshSteamView('sync');
    await api.scan();
    pushNotification({ title: t('Steam Library'), body: t('Library refreshed.'), icon: 'steam' });
  } catch (e) {
    const msg = String(e?.message || e).replace(/^Error:\s*/, '');
    await infoDialog({ title: 'Steam Library', message: t(msg) });
  }
}

export function steamAccountItems() {
  if (busy) return [{ type: 'info', label: 'Steam', value: 'Signing in…' }];
  const acc = currentSteamAccount();
  if (!acc) {
    return [
      { type: 'action', icon: 'user', label: 'Sign In to Steam', run: () => steamSignIn() },
      {
        type: 'note',
        label: 'Sign in directly on Steam’s page (supports password or Steam Guard QR code). Your Steam profile picture is automatically applied to your 3N Launcher profile.',
      },
    ];
  }
  const hasMultipleLocal = Array.isArray(state.steamView?.accounts) && state.steamView.accounts.length > 1;
  const hasLinkedLocal = !!state.settings.profileSteamId64;
  const items = [
    { type: 'info', label: 'Steam', value: acc.persona, valueClass: 'ok' },
    { type: 'action', icon: 'image', label: 'Use Steam Profile Picture', run: () => steamSyncAvatar() },
    { type: 'action', icon: 'user', label: 'Switch Steam Account', run: () => steamSignIn({ switchAccount: true }) },
    { type: 'action', icon: 'exit', label: 'Sign Out of Steam', run: () => steamSignOut() },
  ];
  if (hasMultipleLocal || hasLinkedLocal) {
    items.push({
      type: 'action',
      label: 'Choose Local Steam Account',
      value: hasLinkedLocal
        ? state.steamView?.accounts?.find((a) => a.id === state.settings.profileSteamId64)?.name || 'Unavailable'
        : 'Current',
      run: (el) => linkSteam(undefined, el),
    });
  }
  if (hasLinkedLocal) {
    items.push(
      { type: 'action', label: 'Check Steam Account', run: () => checkSteamAccount() },
      { type: 'toggle', key: 'steamSwitchPrompt', label: 'Ask to open Steam when accounts differ' },
      { type: 'action', label: 'Refresh Owned Steam Games', run: syncOwnedSteamGames }
    );
  }
  items.push(
    {
      type: 'toggle',
      label: 'Hide expired Steam packages',
      get: () => !!state.settings.filterExpiredSteam,
      set: async (v) => {
        await api.setSettings({ filterExpiredSteam: v }).then((s) => {
          state.settings = s;
          emit('settings', 'filterExpiredSteam');
        });
        await refreshSteamView();
      },
    },
    { type: 'action', icon: 'external', label: 'Open Steam Client', run: () => api.openSteamClient() }
  );
  return items;
}
