// SPDX-License-Identifier: AGPL-3.0-only
// Unit tests for Discord Web QuickMenu null-safety, WebPointer OSK hit-testing,
// and GameHub system requirements formatting / caching / fallback chain.
import assert from 'node:assert/strict';
import test from 'node:test';

function makeStubEl() {
  return {
    className: '',
    classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
    style: {},
    dataset: {},
    children: [],
    setAttribute() {},
    getAttribute: () => null,
    addEventListener() {},
    removeEventListener() {},
    append() {},
    prepend() {},
    replaceWith() {},
    replaceChildren() {},
    remove() {},
    querySelector: () => null,
    querySelectorAll: () => [],
    closest: () => null,
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 }),
  };
}

globalThis.window ??= Object.assign(new EventTarget(), {
  api: { on: () => () => {} },
  innerWidth: 1920,
  innerHeight: 1080,
  focus() {},
});
globalThis.window.api ??= { on: () => () => {} };
globalThis.window.api.on ??= () => () => {};
globalThis.document ??= Object.assign(new EventTarget(), {
  body: makeStubEl(),
  head: makeStubEl(),
  documentElement: makeStubEl(),
  getElementById: () => null,
  querySelector: () => null,
  querySelectorAll: () => [],
  createElement: () => makeStubEl(),
  createTextNode: (t) => ({ textContent: t }),
  hasFocus: () => true,
});
globalThis.document.body ??= makeStubEl();
globalThis.document.head ??= makeStubEl();
globalThis.document.documentElement ??= makeStubEl();
globalThis.document.getElementById ??= () => null;
globalThis.document.querySelector ??= () => null;
globalThis.document.querySelectorAll ??= () => [];
globalThis.document.createElement ??= () => makeStubEl();
globalThis.document.createTextNode ??= (t) => ({ textContent: t });
globalThis.location ??= { href: 'http://app.localhost/ui/index.html' };
globalThis.localStorage ??= { getItem: () => null, setItem: () => {}, removeItem: () => {} };
globalThis.ResizeObserver ??= class { observe() {} unobserve() {} disconnect() {} };
globalThis.IntersectionObserver ??= class { observe() {} unobserve() {} disconnect() {} };
globalThis.MutationObserver ??= class { observe() {} disconnect() {} };
globalThis.requestAnimationFrame ??= (fn) => setTimeout(() => fn(Date.now()), 0);
globalThis.cancelAnimationFrame ??= (id) => clearTimeout(id);
globalThis.getComputedStyle ??= () => ({ getPropertyValue: () => '', fontSize: '10px' });
globalThis.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { state, api } = await import('../renderer/js/state.js');
const { party, discordWeb } = await import('../renderer/js/discord.js');
const { QuickMenu } = await import('../renderer/js/views/quickmenu.js');
const { isPointInField, stripInvisibleChars } = await import('../renderer/js/ui/webpointer.js');
const {
  formatReqLine,
  reqHtml,
  reqPreviewHtml,
  normReqTitle,
  pickReq,
  reqCacheKey,
  fetchRequirements,
  _resetReqCache,
} = await import('../renderer/js/ui/gamehub.js');

function makeQmCtx() {
  const ctx = Object.create(QuickMenu.prototype);
  ctx.overlay = false;
  ctx.gbTab = '';
  ctx.panel = null;
  ctx.router = { open() {} };
  ctx.close = () => {};
  ctx.openPanelById = () => {};
  ctx.openDiscordFriend = () => {};
  ctx.startDiscordLogin = () => {};
  return ctx;
}

test('QuickMenu handles webInCall() when RPC party.state is null or has no channel', () => {
  state.games = [];
  state.downloads = [];
  state.notifications = [];
  state.lastCapture = null;
  state.settings = { ...(state.settings || {}), discordWebConnected: true };

  const call = { active: true, title: 'Geral', muted: false, deafened: false, channelId: '123456' };
  discordWeb.state = { signedIn: true, call };

  for (const rpcState of [null, { status: 'ready', channel: null, members: null }]) {
    party.state = rpcState;
    const qm = makeQmCtx();

    const sig = qm.cardSignature();
    assert.match(sig, /\|web\|123456\|Geral\|0\|0\|/);

    const pSig = qm.partySig();
    assert.match(pSig, /w:true\|false\|false\|Geral/);

    const cards = qm.cardDefs();
    const partyCard = cards.find((c) => c.party);
    assert.ok(partyCard, 'expected a party card during web voice call');
    assert.equal(partyCard.webCall, true);
    assert.equal(partyCard.title, 'Geral');

    const panel = qm.partyPanel();
    assert.equal(panel.title, 'Geral');
    const btnRow = panel.rows.find((r) => r.type === 'buttons');
    assert.ok(btnRow, 'expected voice control buttons row');
    const labels = btnRow.buttons().map((b) => b.label);
    assert.deepEqual(labels, ['Mute', 'Deafen', 'Leave']);
  }
});

test('QuickMenu cardSig1 distinguishes webCall vs RPC party and tracks mute/deaf changes', () => {
  party.state = { status: 'ready', channel: { id: '1', name: 'Geral' }, members: [] };
  const qm = makeQmCtx();

  const webUnmuted = { party: true, webCall: true, cap: 'Voice Call · Discord', title: 'Geral', sub: 'In voice call' };
  const webMuted = { party: true, webCall: true, cap: 'Voice Call · Discord', title: 'Geral', sub: 'Muted' };
  const rpcSameText = { party: true, webCall: false, cap: 'Voice Call · Discord', title: 'Geral', sub: 'In voice call' };

  assert.notEqual(qm.cardSig1(webUnmuted), qm.cardSig1(webMuted));
  assert.notEqual(qm.cardSig1(webUnmuted), qm.cardSig1(rpcSameText));
});

test('WebPointer isPointInField validates padding, labels, zoom and zero-size rects', () => {
  const fieldRect = { left: 320, top: 900, right: 1200, bottom: 944, width: 880, height: 44 };
  const labelRect = { left: 320, top: 860, right: 420, bottom: 880, width: 100, height: 20 };

  assert.equal(isPointInField({ x: 500, y: 920 }, fieldRect, [labelRect], 1), true);
  assert.equal(isPointInField({ x: 308, y: 920 }, fieldRect, [labelRect], 1), true); // inside 12px pad
  assert.equal(isPointInField({ x: 307, y: 920 }, fieldRect, [labelRect], 1), false); // outside 12px pad
  assert.equal(isPointInField({ x: 40, y: 200 }, fieldRect, [labelRect], 1), false); // server/channel sidebar
  assert.equal(isPointInField({ x: 350, y: 856 }, fieldRect, [labelRect], 1), true); // label + 4px pad
  assert.equal(isPointInField({ x: 350, y: 855 }, fieldRect, [labelRect], 1), false); // above label pad

  // Zoom scaling: clickAt in CSS pixels divided by zoom factor maps to page coords.
  assert.equal(isPointInField({ x: 400, y: 1125 }, fieldRect, [], 1.25), true); // (320, 900)
  assert.equal(isPointInField({ x: 256, y: 720 }, fieldRect, [], 0.8), true); // (320, 900)
  assert.equal(isPointInField({ x: 500, y: 920 }, { left: 320, top: 900, right: 320, bottom: 944, width: 0, height: 44 }, [], 1), false);
  assert.equal(isPointInField(null, fieldRect, [], 1), true);

  assert.equal(stripInvisibleChars('\u200B\u200C\u200D\uFEFFHello\u200B world'), 'Hello world');
});

test('system requirements escape HTML/XSS and fall back to recommended preview', () => {
  const line = formatReqLine('OS: <img src=x onerror=alert(1)>');
  assert.equal(line, '<strong>OS:</strong> &lt;img src=x onerror=alert(1)&gt;');

  const html = reqHtml('# Minimum\nGPU: <script>alert(1)</script>');
  assert.ok(!html.includes('<script>'));
  assert.ok(html.includes('&lt;script&gt;alert(1)&lt;/script&gt;'));

  const preview = reqPreviewHtml({
    minimum: '# Minimum\n',
    recommended: '# Recommended\nCPU: Ryzen 5\nRAM: 16 GB',
  });
  assert.ok(preview.includes('<strong>CPU:</strong> Ryzen 5'));
  assert.ok(preview.includes('<strong>RAM:</strong> 16 GB'));
  assert.equal(pickReq({ minimum: '  ', recommended: '' }), null);
});

test('normReqTitle keeps Unicode letters and guards empty punctuation-only titles', async () => {
  assert.equal(normReqTitle('Grand Theft Auto™ V'), 'grand theft auto v');
  assert.equal(normReqTitle('Pokémon™ Legends'), 'pokémon legends');
  assert.equal(normReqTitle('原神'), '原神');
  assert.equal(normReqTitle('!!!'), '');

  _resetReqCache();
  let searchCalls = 0;
  const saved = {
    epicstoreProduct: api.epicstoreProduct,
    epicstoreSearch: api.epicstoreSearch,
    searchSteam: api.searchSteam,
    storeApp: api.storeApp,
  };
  api.epicstoreProduct = async () => null;
  api.epicstoreSearch = async () => { searchCalls++; return { items: [{ name: '---', slug: 'bad' }] }; };
  api.searchSteam = async () => { searchCalls++; return [{ name: '???', appid: 999 }]; };
  api.storeApp = async () => ({ minimum: 'OS: Win 11' });
  try {
    const res = await fetchRequirements({ id: 'e1', source: 'epic', name: '!!!' });
    assert.equal(res, null);
    assert.equal(searchCalls, 0);
  } finally {
    Object.assign(api, saved);
  }
});

test('fetchRequirements deduplicates in-flight calls, caches results and uses Epic fallback chain', async () => {
  _resetReqCache();
  const saved = {
    epicstoreProduct: api.epicstoreProduct,
    epicstoreSearch: api.epicstoreSearch,
    searchSteam: api.searchSteam,
    storeApp: api.storeApp,
  };
  const calls = [];
  api.epicstoreProduct = async (slug) => {
    calls.push(`epicProduct:${slug}`);
    return null;
  };
  api.epicstoreSearch = async (q) => {
    calls.push(`epicSearch:${q}`);
    return { items: [{ name: 'Other Game', slug: 'other' }] };
  };
  api.searchSteam = async (q) => {
    calls.push(`steamSearch:${q}`);
    return [{ name: 'Hades™', appid: 1145360 }];
  };
  api.storeApp = async (appid) => {
    calls.push(`storeApp:${appid}`);
    await new Promise((r) => setTimeout(r, 15));
    return { minimum: 'OS: Windows 10', recommended: 'RAM: 8 GB' };
  };
  try {
    const game = { id: 'epic-hades', source: 'epic', epicSlug: 'hades', name: 'Hades' };
    assert.match(reqCacheKey(game), /\|epic\|\|hades\|\|\|epic-hades$/);

    const [a, b] = await Promise.all([fetchRequirements(game), fetchRequirements(game)]);
    assert.deepEqual(a, { minimum: 'OS: Windows 10', recommended: 'RAM: 8 GB' });
    assert.deepEqual(b, a);
    assert.deepEqual(calls, [
      'epicProduct:hades',
      'epicSearch:Hades',
      'steamSearch:Hades',
      'storeApp:1145360',
    ]);

    // Second call hits cache without issuing new IPC calls.
    const c = await fetchRequirements(game);
    assert.deepEqual(c, a);
    assert.equal(calls.length, 4);
  } finally {
    Object.assign(api, saved);
  }
});
