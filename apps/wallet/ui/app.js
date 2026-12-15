'use strict';
const { invoke } = window.__TAURI__.core;

// ── DOM helpers (all text goes through textContent / text nodes) ─────────────
function h(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === 'class') e.className = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (v === true) e.setAttribute(k, '');
    else if (v !== false && v != null) e.setAttribute(k, v);
  }
  for (const c of kids.flat()) if (c != null && c !== false) e.append(c.nodeType ? c : document.createTextNode(c));
  return e;
}
const $app = document.getElementById('app');
const mount = (...n) => { $app.replaceChildren(...n); };
const ICONS = {
  home: '<path d="M3 11l9-8 9 8"/><path d="M5 10v10h14V10"/>', send: '<path d="M22 2L11 13"/><path d="M22 2l-7 20-4-9-9-4z"/>',
  recv: '<path d="M12 3v14"/><path d="M6 11l6 6 6-6"/><path d="M5 21h14"/>', act: '<path d="M3 12h4l3-8 4 16 3-8h4"/>',
  cog: '<circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1L7 17M17 7l2.1-2.1"/>',
  lock: '<rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 118 0v4"/>', ok: '<path d="M5 12l5 5 9-10"/>',
  down: '<path d="M12 5v14"/><path d="M6 13l6 6 6-6"/>', up: '<path d="M12 19V5"/><path d="M6 11l6-6 6 6"/>',
};
// Icons are constant strings defined above (never user data).
function icon(name) {
  const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  s.setAttribute('viewBox', '0 0 24 24');
  s.innerHTML = ICONS[name];
  return s;
}
let toastTimer;
function toast(msg) {
  const el = document.getElementById('toast');
  el.textContent = msg; el.classList.add('show');
  clearTimeout(toastTimer); toastTimer = setTimeout(() => el.classList.remove('show'), 2200);
}
const errMsg = (e) => tr(typeof e === 'string' ? e : (e && e.message) || String(e));
function busy(btn, on, label) {
  btn.disabled = on;
  btn.replaceChildren(...(on ? [h('span', { class: 'spin' }), label] : [label]));
}
async function copy(text) {
  try { await navigator.clipboard.writeText(text); toast(t('copied')); } catch { toast(text); }
}
function langPicker(extraClass) {
  const sel = h('select', { class: 'langsel ' + (extraClass || ''), 'aria-label': t('language') },
    Object.entries(LANGS).map(([code, name]) => h('option', { value: code, selected: code === lang }, name)));
  sel.addEventListener('change', () => { lang = sel.value; localStorage.setItem('lang', lang); document.documentElement.lang = lang; route(); });
  return sel;
}
const langSwitch = () => h('div', { class: 'lang' }, langPicker());
function modal(content) {
  const root = document.getElementById('modal-root');
  const close = () => root.replaceChildren();
  const ov = h('div', { class: 'overlay', onclick: (e) => { if (e.target === ov) close(); } }, h('div', { class: 'modal' }, content(close)));
  root.replaceChildren(ov);
  return close;
}
function passwordModal(title, action) {
  modal((close) => {
    const pw = h('input', { type: 'password', placeholder: t('pass') });
    const err = h('p', { class: 'err' });
    const go = h('button', { class: 'btn' }, t('next'));
    const run = async () => {
      busy(go, true, t('next')); err.textContent = '';
      try { await action(pw.value); close(); } catch (e) { err.textContent = errMsg(e); busy(go, false, t('next')); }
    };
    go.addEventListener('click', run);
    pw.addEventListener('keydown', (e) => e.key === 'Enter' && run());
    setTimeout(() => pw.focus(), 50);
    return [h('h2', null, title), h('p', { class: 'hint' }, t('confirmPass')),
      h('div', { class: 'stack', style: 'margin-top:16px' }, pw, err, h('div', { class: 'row' }, h('button', { class: 'btn ghost', onclick: close }, t('cancel')), go))];
  });
}

// ── Router ───────────────────────────────────────────────────────────────────
let state = null;
let currentTab = 'home';
async function route() {
  clearInterval(poll);
  state = await invoke('wallet_state');
  if (state.unlocked) return showMain(currentTab);
  return state.exists ? showUnlock() : showWelcome();
}
const panel = (children, wide) => h('div', { class: 'center' }, langSwitch(), h('div', { class: 'panel' + (wide ? ' wide' : '') }, children));

function showWelcome() {
  mount(panel([
    h('img', { class: 'logo', src: 'logo.png', alt: '' }), h('h1', null, t('welcomeTitle')), h('p', { class: 'sub' }, t('welcomeSub')),
    h('div', { class: 'stack' },
      h('button', { class: 'btn', onclick: startCreate }, t('create')),
      h('button', { class: 'btn ghost', onclick: showRestore }, t('restore'))),
    h('p', { class: 'hint', style: 'text-align:center;margin-top:22px' }, t('testnetNote')),
  ]));
}

// ── Create flow ──────────────────────────────────────────────────────────────
async function startCreate() {
  let words;
  try { words = await invoke('create_start'); } catch (e) { toast(errMsg(e)); return; }
  showBackup(words);
}
const steps = (n) => h('div', { class: 'steps' }, [1, 2, 3].map((i) => h('span', { class: i <= n ? 'on' : '' })));
const wordGrid = (words, blur) => h('div', { class: 'words' + (blur ? ' blur' : '') }, words.map((w, i) => h('div', { class: 'word' }, h('i', null, String(i + 1)), h('b', null, w))));

function showBackup(words) {
  let shown = false;
  const grid = wordGrid(words, true);
  const next = h('button', { class: 'btn', disabled: true, onclick: () => showVerify(words) }, t('iSaved'));
  const tog = h('button', { class: 'btn ghost small', onclick: () => { shown = !shown; grid.classList.toggle('blur', !shown); tog.textContent = shown ? t('hide') : t('reveal'); next.disabled = !shown; } }, t('reveal'));
  mount(panel([steps(1), h('h1', null, t('backupTitle')), h('p', { class: 'sub' }, t('backupSub')), grid,
    h('div', { class: 'row between' }, tog), h('div', { class: 'notice', style: 'margin:16px 0' }, t('backupWarn')), next], true));
}
function showVerify(words) {
  const idx = [...Array(24).keys()].sort(() => Math.random() - 0.5).slice(0, 3).sort((a, b) => a - b);
  const inputs = idx.map((i) => h('input', { placeholder: `${t('word')} #${i + 1}`, autocomplete: 'off', spellcheck: 'false' }));
  const err = h('p', { class: 'err' });
  const go = h('button', { class: 'btn', onclick: () => {
    if (inputs.every((el, k) => el.value.trim().toLowerCase() === words[idx[k]])) showSetPassword();
    else err.textContent = t('verifyFail');
  } }, t('next'));
  mount(panel([steps(2), h('h1', null, t('verifyTitle')), h('p', { class: 'sub' }, t('verifySub')),
    h('div', { class: 'stack' }, inputs, err, go, h('button', { class: 'back', onclick: () => showBackup(words) }, t('back')))]));
}
function showSetPassword() {
  const p1 = h('input', { type: 'password', placeholder: t('pass') });
  const p2 = h('input', { type: 'password', placeholder: t('pass2') });
  const err = h('p', { class: 'err' });
  const go = h('button', { class: 'btn' }, t('finish'));
  go.addEventListener('click', async () => {
    err.textContent = '';
    if (p1.value.length < 8) { err.textContent = t('passHint'); return; }
    if (p1.value !== p2.value) { err.textContent = t('passMismatch'); return; }
    busy(go, true, t('finish'));
    try { await invoke('create_confirm', { password: p1.value }); currentTab = 'home'; await route(); }
    catch (e) { err.textContent = errMsg(e); busy(go, false, t('finish')); }
  });
  mount(panel([steps(3), h('h1', null, t('passTitle')), h('p', { class: 'sub' }, t('passSub')),
    h('div', { class: 'stack' }, p1, p2, h('p', { class: 'hint' }, t('passHint')), err, go)]));
}

// ── Restore / unlock ─────────────────────────────────────────────────────────
function showRestore() {
  const words = h('textarea', { placeholder: 'word1 word2 word3 …', spellcheck: 'false', autocomplete: 'off' });
  const p1 = h('input', { type: 'password', placeholder: t('pass') });
  const p2 = h('input', { type: 'password', placeholder: t('pass2') });
  const err = h('p', { class: 'err' });
  const go = h('button', { class: 'btn' }, t('restoreBtn'));
  go.addEventListener('click', async () => {
    err.textContent = '';
    if (p1.value !== p2.value) { err.textContent = t('passMismatch'); return; }
    busy(go, true, t('restoreBtn'));
    try { await invoke('restore_wallet', { phrase: words.value, password: p1.value }); words.value = ''; currentTab = 'home'; await route(); }
    catch (e) { err.textContent = errMsg(e); busy(go, false, t('restoreBtn')); }
  });
  mount(panel([h('button', { class: 'back', onclick: showWelcome }, t('back')), h('h1', null, t('restoreTitle')), h('p', { class: 'sub' }, t('restoreSub')),
    h('div', { class: 'stack' }, words, p1, p2, h('p', { class: 'hint' }, t('passHint')), err, go)], true));
}
function showUnlock() {
  const pw = h('input', { type: 'password', placeholder: t('pass') });
  const err = h('p', { class: 'err' });
  const go = h('button', { class: 'btn' }, t('unlock'));
  const run = async () => {
    err.textContent = ''; busy(go, true, t('unlock'));
    try { await invoke('unlock', { password: pw.value }); pw.value = ''; await route(); }
    catch (e) { err.textContent = errMsg(e); busy(go, false, t('unlock')); }
  };
  go.addEventListener('click', run);
  pw.addEventListener('keydown', (e) => e.key === 'Enter' && run());
  mount(panel([h('img', { class: 'logo', src: 'logo.png', alt: '' }), h('h1', null, t('unlockTitle')), h('p', { class: 'sub' }, t('unlockSub')), h('div', { class: 'stack' }, pw, err, go)]));
  setTimeout(() => pw.focus(), 80);
}

// ── Main app ─────────────────────────────────────────────────────────────────
let cache = { overview: null, history: null, online: true };
let poll;
const fmt = (s) => { const [i, d] = s.split('.'); return i.replace(/\B(?=(\d{3})+(?!\d))/g, ',') + (d ? '.' + d : ''); };
const short = (s) => (s.length > 18 ? s.slice(0, 10) + '…' + s.slice(-6) : s);
const NAV = [['home', 'wallet', 'home'], ['send', 'send', 'send'], ['receive', 'receive', 'recv'], ['activity', 'activity', 'act'], ['settings', 'settings', 'cog']];
const netLabel = () => (cache.online ? `${t('testnet')} · ${t('block')} ${cache.overview ? cache.overview.height : '…'}` : t('offline'));

function showMain(tab) {
  clearInterval(poll);
  currentTab = tab;
  const side = h('aside', { class: 'side' },
    h('div', { class: 'brand' }, h('img', { src: 'logo.png', alt: '' }), h('div', null, 'ADEL', h('small', null, 'Wallet'))),
    NAV.map(([id, label, ic]) => h('button', { class: 'nav' + (id === tab ? ' on' : ''), onclick: () => showMain(id) }, icon(ic), t(label))),
    h('div', { class: 'spacer' }),
    h('div', { class: 'net' }, h('span', { class: 'dot' + (cache.online ? '' : ' off'), id: 'netdot' }), h('span', { id: 'netlbl' }, netLabel())),
    h('button', { class: 'nav', onclick: async () => { await invoke('lock'); cache = { overview: null, history: null, online: true }; currentTab = 'home'; route(); } }, icon('lock'), t('lock')));
  const main = h('main', { class: 'main' });
  mount(h('div', { class: 'shell' }, side, main));
  ({ home: viewHome, send: viewSend, receive: viewReceive, activity: viewActivity, settings: viewSettings })[tab](main);
}
async function refresh() {
  try {
    const [o, hs] = await Promise.all([invoke('overview'), invoke('history')]);
    cache = { overview: o, history: hs, online: true };
  } catch (e) { cache.online = false; }
  const dot = document.getElementById('netdot'), lbl = document.getElementById('netlbl');
  if (dot) dot.classList.toggle('off', !cache.online);
  if (lbl) lbl.textContent = netLabel();
}
function autoRefresh(render) {
  clearInterval(poll);
  const run = async () => { await refresh(); if (document.querySelector('.main')) render(); };
  run(); poll = setInterval(run, 15000);
}
const header = (title) => h('div', { class: 'head' }, h('h1', null, title), h('span', { class: 'pill' }, t('testnet')));

function txRow(x) {
  return h('div', { class: 'tx' },
    h('div', { class: 'ico ' + (x.incoming ? 'in' : 'out') }, icon(x.incoming ? 'down' : 'up')),
    h('div', { class: 'grow' }, h('div', { class: 't' }, x.incoming ? t('received') : t('sent')), h('div', { class: 's' }, `${t('block_')} ${x.height} · ${x.txid}`)),
    h('div', { class: 'amt ' + (x.incoming ? 'in' : 'out') }, (x.incoming ? '+' : '−') + fmt(x.amount) + ' ADEL'));
}
function activityList(items) {
  if (items && items.length) return h('div', null, items.map(txRow));
  const lines = (items ? t('noTx') : t('loading')).split('\n');
  return h('div', { class: 'empty' }, lines.flatMap((l, i) => [i ? h('br') : null, l]));
}

function viewHome(main) {
  main.replaceChildren(h('div', { class: 'view' }, header(t('wallet')), h('div', { class: 'card sk', style: 'height:230px' })));
  autoRefresh(() => {
    const o = cache.overview;
    if (!o) { main.replaceChildren(h('div', { class: 'view' }, header(t('wallet')), h('div', { class: 'card empty' }, t('offline')))); return; }
    const [bi, bd] = fmt(o.total).split('.');
    main.replaceChildren(h('div', { class: 'view' }, header(t('wallet')),
      h('div', { class: 'hero' }, h('div', { class: 'lbl' }, t('balance')),
        h('div', { class: 'balance' }, h('span', null, bi, h('span', { style: 'font-size:30px;opacity:.65' }, '.' + (bd || '0'))), h('small', null, 'ADEL')),
        h('div', { class: 'stats' },
          h('div', { class: 'stat' }, h('b', null, fmt(o.spendable)), h('span', null, t('spendable'))),
          h('div', { class: 'stat' }, h('b', null, fmt(o.locked)), h('span', null, t('locked'))))),
      h('div', { class: 'grid2' },
        h('div', { class: 'card' }, h('h2', null, t('yourAddress')), h('div', { class: 'addr', style: 'margin:14px 0' }, o.address),
          h('div', { class: 'row' }, h('button', { class: 'btn small', onclick: () => copy(o.address) }, t('copy')), h('button', { class: 'btn ghost small', onclick: () => showMain('receive') }, 'QR'))),
        h('div', { class: 'card' }, h('div', { class: 'row between', style: 'margin-bottom:6px' }, h('h2', null, t('recent')), h('button', { class: 'btn ghost small', onclick: () => showMain('activity') }, t('all'))),
          activityList(cache.history && cache.history.slice(0, 4))))));
  });
}
async function viewReceive(main) {
  main.replaceChildren(h('div', { class: 'view' }, header(t('receive')), h('div', { class: 'card sk', style: 'height:300px;max-width:520px;margin:0 auto' })));
  try {
    const [o, svg] = await Promise.all([invoke('overview'), invoke('address_qr')]);
    const qr = h('div', { class: 'qr' });
    qr.innerHTML = svg; // SVG rendered by our own backend from the address
    main.replaceChildren(h('div', { class: 'view' }, header(t('receive')), h('div', { class: 'card', style: 'max-width:520px;margin:0 auto;text-align:center' },
      qr, h('p', { class: 'hint' }, t('receiveSub')), h('div', { class: 'addr', style: 'margin:16px 0;text-align:left' }, o.address), h('button', { class: 'btn', onclick: () => copy(o.address) }, t('copy')))));
  } catch (e) {
    main.replaceChildren(h('div', { class: 'view' }, header(t('receive')), h('div', { class: 'card empty' }, errMsg(e))));
  }
}
function viewActivity(main) {
  main.replaceChildren(h('div', { class: 'view' }, header(t('activity')), h('div', { class: 'card' }, activityList(null))));
  autoRefresh(() => main.replaceChildren(h('div', { class: 'view' }, header(t('activity')), h('div', { class: 'card' }, activityList(cache.history || [])))));
}
function viewSend(main) {
  const to = h('input', { placeholder: 'tadel1…', spellcheck: 'false', autocomplete: 'off' });
  const amt = h('input', { placeholder: '0.0', inputmode: 'decimal', autocomplete: 'off' });
  const err = h('p', { class: 'err' });
  const go = h('button', { class: 'btn' }, t('review'));
  const maxBtn = h('button', { class: 'btn ghost small', onclick: async () => {
    try { const o = await invoke('overview'); amt.value = o.spendable; } catch (e) { err.textContent = errMsg(e); }
  } }, t('max'));
  go.addEventListener('click', async () => {
    err.textContent = ''; busy(go, true, t('review'));
    try { confirmSend(await invoke('send_preview', { to: to.value, amount: amt.value }), to.value, amt.value); }
    catch (e) { err.textContent = errMsg(e); }
    busy(go, false, t('review'));
  });
  main.replaceChildren(h('div', { class: 'view' }, header(t('send')), h('div', { class: 'card stack', style: 'max-width:560px;margin:0 auto' },
    h('div', null, h('label', null, t('to')), to), h('div', null, h('div', { class: 'row between' }, h('label', null, t('amount')), maxBtn), amt), err, go)));
}
function confirmSend(p, to, amount) {
  modal((close) => {
    const err = h('p', { class: 'err' });
    const go = h('button', { class: 'btn' }, t('confirmSend'));
    go.addEventListener('click', async () => {
      busy(go, true, t('confirmSend'));
      try {
        const txid = await invoke('send_confirm', { to, amount });
        close();
        modal((c2) => [h('div', { class: 'check' }, icon('ok')), h('h2', { style: 'text-align:center' }, t('sentOk')), h('p', { class: 'hint', style: 'text-align:center' }, t('sentSub')),
          h('div', { class: 'addr', style: 'margin:16px 0;font-size:12px' }, txid), h('button', { class: 'btn', onclick: () => { c2(); showMain('home'); } }, t('done'))]);
      } catch (e) { err.textContent = errMsg(e); busy(go, false, t('confirmSend')); }
    });
    return [h('h2', null, t('send')), h('div', { style: 'margin:14px 0' },
      h('div', { class: 'kv' }, h('span', null, t('to')), h('span', { class: 'mono' }, short(p.to))),
      h('div', { class: 'kv' }, h('span', null, t('amount')), h('span', null, fmt(p.amount) + ' ADEL')),
      h('div', { class: 'kv' }, h('span', null, t('fee')), h('span', null, fmt(p.fee) + ' ADEL')),
      h('div', { class: 'kv total' }, h('span', null, t('total')), h('span', null, fmt(p.total) + ' ADEL'))),
      err, h('div', { class: 'row' }, h('button', { class: 'btn ghost', onclick: close }, t('cancel')), go)];
  });
}
function viewSettings(main) {
  const url = h('input', { value: state.rpc_url, spellcheck: 'false' });
  const uerr = h('p', { class: 'err' });
  const save = h('button', { class: 'btn small', onclick: async () => {
    uerr.textContent = '';
    try { state.rpc_url = await invoke('set_rpc_url', { url: url.value }); url.value = state.rpc_url; toast(t('saved')); } catch (e) { uerr.textContent = errMsg(e); }
  } }, t('save'));
  const showWords = () => passwordModal(t('showWords'), async (pw) => {
    const words = await invoke('reveal_phrase', { password: pw });
    setTimeout(() => modal((close) => [h('h2', null, t('backupTitle')), wordGrid(words, false), h('div', { class: 'notice', style: 'margin-bottom:16px' }, t('backupWarn')), h('button', { class: 'btn', onclick: close }, t('done'))]), 50);
  });
  const remove = () => passwordModal(t('remove'), async (pw) => {
    await invoke('delete_wallet', { password: pw });
    cache = { overview: null, history: null, online: true }; currentTab = 'home'; setTimeout(route, 50);
  });
  main.replaceChildren(h('div', { class: 'view' }, header(t('settings')), h('div', { class: 'stack' },
    h('div', { class: 'card stack' }, h('h2', null, t('node')), h('p', { class: 'hint' }, t('nodeHint')), url, uerr, h('div', null, save)),
    h('div', { class: 'card stack' }, h('h2', null, t('security')),
      h('div', { class: 'row between' }, h('div', null, h('b', null, t('showWords')), h('p', { class: 'hint', style: 'margin:4px 0 0' }, t('showWordsSub'))), h('button', { class: 'btn ghost small', onclick: showWords }, t('showWords')))),
    h('div', { class: 'card stack' }, h('h2', null, t('danger')), h('p', { class: 'hint' }, t('dangerSub')), h('div', null, h('button', { class: 'btn danger small', onclick: remove }, t('remove')))),
    h('div', { class: 'card stack' }, h('h2', null, t('language')), h('div', null, langPicker('wide'))),
    h('div', { class: 'card' }, h('h2', null, t('about')), h('p', { class: 'hint' }, `ADEL Wallet v${state.version} · ML-DSA-65 (FIPS 204) · ${t('testnet')}`)))));
}

document.documentElement.lang = lang;
route();
