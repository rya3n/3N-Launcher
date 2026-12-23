// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import { DownloadBatch } from '../renderer/js/ui/downloadBatch.js';

globalThis.window = Object.assign(new EventTarget(), { api: {} });
globalThis.document = new EventTarget();
const { state, homeGames } = await import('../renderer/js/state.js');
const job = (appid, status = 'downloading') => ({ appid, status });

test('Home always fills available slots and retains pins inside and outside the previous cutoff', () => {
  state.settings = { homeCount: 6, homeSort: 'recent' };
  for (let mask = 0; mask < 256; mask++) {
    state.games = Array.from({ length: 8 }, (_, id) => ({
      id: String(id), name: 'Game' + id, addedAt: 100 - id, pinnedHome: !!(mask & (1 << id)),
    }));
    const selected = homeGames('game');
    assert.equal(selected.length, 6);
    assert.equal(new Set(selected).size, 6);
    assert(state.games.filter((g) => g.pinnedHome).slice(0, 5).every((g) => selected.includes(g)));
    assert.deepEqual(selected, state.games.filter((g) => selected.includes(g)));
  }
});

test('recent sort includes installation time while excluding hidden and uninstalled pins', () => {
  state.settings = { homeCount: 6, homeSort: 'recent' };
  state.games = [
    { id: 'hidden', hidden: true, pinnedHome: true },
    { id: 'old', lastPlayed: 100 },
    { id: 'new', addedAt: 120 },
    { id: 'uninstalled', installed: false, pinnedHome: true },
  ];
  assert.deepEqual(homeGames('game').map(g => g.id), ['new', 'old']);
});

test('empty, cancelled, failed and paused queues cannot trigger a scheduled action', () => {
  const b = new DownloadBatch();
  assert.equal(b.update([]), 'empty');
  assert.equal(b.update([job('1', 'paused')]), 'busy');
  assert.equal(b.update([]), 'unconfirmed');
  assert.equal(b.finish('other'), 'unconfirmed');
  assert.equal(b.update([job('1', 'error')]), 'failed');
});

test('every job needs its own success event in either arrival order', () => {
  const b = new DownloadBatch();
  assert.equal(b.update([job('1'), job('legendary:game')]), 'busy');
  assert.equal(b.finish('1'), 'busy');
  assert.equal(b.update([job('legendary:game'), job('xbox:game', 'queued')]), 'busy');
  assert.equal(b.update([job('xbox:game', 'installing')]), 'unconfirmed');
  assert.equal(b.finish('legendary:game'), 'busy');
  assert.equal(b.update([]), 'unconfirmed');
  assert.equal(b.finish('xbox:game'), 'ready');
  assert.equal(b.update([job('1')]), 'busy');
  assert.equal(b.update([]), 'unconfirmed');
});

test('Steam download pause and cancel require api.downloadsControl', async () => {
  globalThis.window.api.on ??= () => () => {};
  globalThis.localStorage ??= { getItem: () => null, setItem: () => {} };
  globalThis.document.getElementById ??= () => null;
  globalThis.document.querySelector ??= () => null;
  globalThis.document.createElement ??= () => ({ classList: { add() {}, remove() {}, toggle() {} }, setAttribute() {}, addEventListener() {}, append() {}, style: {} });
  globalThis.ResizeObserver ??= class { observe() {} unobserve() {} disconnect() {} };
  globalThis.IntersectionObserver ??= class { observe() {} unobserve() {} disconnect() {} };
  globalThis.MutationObserver ??= class { observe() {} disconnect() {} };
  globalThis.document.documentElement ??= { addEventListener() {}, dataset: {} };
  globalThis.document.body ??= { addEventListener() {}, append() {}, classList: { add() {}, remove() {}, toggle() {} } };
  const dlMod = await import('../renderer/js/ui/downloads.js');
  const steamDl = { appid: '480', source: 'steam', status: 'downloading' };
  const xboxDl = { appid: 'xbox:ABC123DEF456', xbox: true, status: 'downloading' };
  const store3nDl = { appid: 'store3n:dkc', store3n: true, status: 'downloading' };

  delete globalThis.window.api.downloadsControl;
  assert.equal(dlMod.canPauseDownload(steamDl), false);
  assert.equal(dlMod.canCancelDownload(steamDl), false);
  assert.equal(dlMod.canPauseDownload(xboxDl), true);
  assert.equal(dlMod.canCancelDownload(store3nDl), true);

  globalThis.window.api.downloadsControl = async () => ({});
  assert.equal(dlMod.canPauseDownload(steamDl), true);
  assert.equal(dlMod.canCancelDownload(steamDl), true);
});
