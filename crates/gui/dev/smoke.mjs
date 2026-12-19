// Dev-only smoke test for ../ui without a browser: a tiny DOM (enough for app.js), the mock backend,
// then start-up, tab switching, drive selection, list edits and progress/task events.
// Usage: node crates/gui/dev/smoke.mjs        (exit code 1 on any failure)
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const html = fs.readFileSync(path.join(ui, 'index.html'), 'utf8');
const appSrc = fs.readFileSync(path.join(ui, 'app.js'), 'utf8');
const mockSrc = fs.readFileSync(path.join(here, 'mock-tauri.js'), 'utf8');
const failures = [];
const check = (ok, msg) => { if (!ok) failures.push(msg); };
process.on('exit', (code) => { if (code && failures.length) console.error('SMOKE FAIL\n - ' + failures.join('\n - ')); });

// ---------------- static checks: ids ----------------
const ids = [...html.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1]);
const dup = ids.filter((v, i) => ids.indexOf(v) !== i);
check(!dup.length, `duplicate ids: ${dup.join(' ')}`);
const used = new Set([...appSrc.matchAll(/(?:\$|\bon)\('([^']+)'/g)].map((m) => m[1]));
for (const id of used) check(ids.includes(id), `app.js uses #${id} but index.html has none`);
check(!/<script(?![^>]*\bsrc=)[^>]*>/i.test(html), 'inline <script> (CSP)');
check(!/\son[a-z]+\s*=/i.test(html), 'on*= attribute (CSP)');
const sprite = new Set([...html.matchAll(/<symbol id="i-([^"]+)"/g)].map((m) => m[1]));
for (const m of html.matchAll(/href="#i-([^"]+)"/g)) check(sprite.has(m[1]), `icon i-${m[1]} missing from sprite`);
for (const m of appSrc.matchAll(/icon\('([^']+)'/g)) check(sprite.has(m[1]), `app.js icon ${m[1]} missing from sprite`);
for (const m of appSrc.matchAll(/ic: '([^']+)'/g)) check(sprite.has(m[1]), `spec icon ${m[1]} missing from sprite`);

// ---------------- a tiny DOM ----------------
const VOID = new Set(['meta', 'link', 'input', 'br', 'img', 'hr', 'use', 'polyline', 'path', 'circle', 'rect']);
class Node {
  constructor(type) { this.nodeType = type; this.childNodes = []; this.parentNode = null; }
  get parentElement() { return this.parentNode && this.parentNode.nodeType === 1 ? this.parentNode : null; }
  get firstChild() { return this.childNodes[0] || null; }
  get lastChild() { return this.childNodes[this.childNodes.length - 1] || null; }
  get textContent() { return this.nodeType === 3 ? this.data : this.childNodes.map((c) => c.textContent).join(''); }
  set textContent(v) {
    if (this.nodeType === 3) { this.data = String(v); return; }
    this.childNodes.forEach((c) => { c.parentNode = null; });
    this.childNodes = [];
    if (v !== '' && v !== null && v !== undefined) this.appendChild(new Text(String(v)));
  }
  appendChild(c) {
    if (c.parentNode) c.parentNode.removeChild(c);
    c.parentNode = this;
    this.childNodes.push(c);
    return c;
  }
  removeChild(c) {
    const i = this.childNodes.indexOf(c);
    if (i >= 0) { this.childNodes.splice(i, 1); c.parentNode = null; }
    return c;
  }
  append(...cs) { for (const c of cs) this.appendChild(typeof c === 'string' ? new Text(c) : c); }
  replaceChildren(...cs) { this.textContent = ''; this.append(...cs); }
  remove() { if (this.parentNode) this.parentNode.removeChild(this); }
  contains(n) { for (let x = n; x; x = x.parentNode) if (x === this) return true; return false; }
}
class Text extends Node { constructor(d) { super(3); this.data = d; } }
class ClassList {
  constructor(e) { this.e = e; }
  get list() { return (this.e.getAttribute('class') || '').split(/\s+/).filter(Boolean); }
  set(l) { this.e.setAttribute('class', l.join(' ')); }
  contains(c) { return this.list.includes(c); }
  add(...cs) { const l = this.list; for (const c of cs) if (!l.includes(c)) l.push(c); this.set(l); }
  remove(...cs) { this.set(this.list.filter((c) => !cs.includes(c))); }
  toggle(c, force) { const on = force === undefined ? !this.contains(c) : !!force; on ? this.add(c) : this.remove(c); return on; }
}
class Element extends Node {
  constructor(tag) {
    super(1);
    this.tagName = tag.toUpperCase();
    this.localName = tag.toLowerCase();
    this.attrs = new Map();
    this.listeners = {};
    this.classList = new ClassList(this);
    const styleStore = {};
    this.style = new Proxy(styleStore, { get: (t, k) => (k === 'setProperty' ? (n, v) => { t[n] = v; } : t[k] ?? ''), set: (t, k, v) => { t[k] = v; return true; } });
    this.dataset = new Proxy({}, {
      get: (t, k) => this.getAttribute('data-' + String(k).replace(/[A-Z]/g, (c) => '-' + c.toLowerCase())) ?? undefined,
      set: (t, k, v) => { this.setAttribute('data-' + String(k).replace(/[A-Z]/g, (c) => '-' + c.toLowerCase()), String(v)); return true; },
    });
    this.scrollTop = 0; this.clientHeight = 100; this.scrollHeight = 100;
    this._checked = null; this._value = null;
  }
  getAttribute(n) { return this.attrs.has(n) ? this.attrs.get(n) : null; }
  setAttribute(n, v) { this.attrs.set(n, String(v)); }
  hasAttribute(n) { return this.attrs.has(n); }
  removeAttribute(n) { this.attrs.delete(n); }
  get id() { return this.getAttribute('id') || ''; }
  set id(v) { this.setAttribute('id', v); }
  get className() { return this.getAttribute('class') || ''; }
  set className(v) { this.setAttribute('class', v); }
  get title() { return this.getAttribute('title') || ''; }
  set title(v) { this.setAttribute('title', v); }
  get type() { return this.getAttribute('type') || (this.localName === 'input' ? 'text' : ''); }
  set type(v) { this.setAttribute('type', v); }
  get tabIndex() { return Number(this.getAttribute('tabindex') ?? -1); }
  set tabIndex(v) { this.setAttribute('tabindex', v); }
  get disabled() { return this.hasAttribute('disabled'); }
  set disabled(v) { v ? this.setAttribute('disabled', '') : this.removeAttribute('disabled'); }
  get open() { return this.hasAttribute('open'); }
  set open(v) { v ? this.setAttribute('open', '') : this.removeAttribute('open'); }
  get checked() { return this._checked ?? this.hasAttribute('checked'); }
  set checked(v) { this._checked = !!v; }
  get children() { return this.childNodes.filter((c) => c.nodeType === 1); }
  get firstElementChild() { return this.children[0] || null; }
  get options() { return this.querySelectorAll('option'); }
  get value() {
    if (this.localName === 'select') {
      const o = this.options;
      const sel = o.find((x) => x._selected) || o[0];
      return sel ? sel.value : '';
    }
    if (this.localName === 'option') return this.getAttribute('value') ?? this.textContent;
    return this._value ?? this.getAttribute('value') ?? '';
  }
  set value(v) {
    if (this.localName === 'select') { for (const o of this.options) o._selected = o.value === String(v); return; }
    if (this.localName === 'option') { this.setAttribute('value', v); return; }
    this._value = String(v);
  }
  addEventListener(t, f) { (this.listeners[t] = this.listeners[t] || []).push(f); }
  dispatchEvent(ev) {
    ev.target = ev.target || this;
    for (let n = this; n && !ev._stop; n = n.parentNode) {
      ev.currentTarget = n;
      const h = n['on' + ev.type];
      if (typeof h === 'function') h.call(n, ev);
      for (const f of (n.listeners && n.listeners[ev.type]) || []) f.call(n, ev);
      if (!ev.bubbles) break;
    }
    return !ev.defaultPrevented;
  }
  click() {
    if (this.disabled) return;
    if (this.localName === 'input' && this.type === 'checkbox') this.checked = !this.checked;
    this.dispatchEvent(makeEvent('click', { bubbles: true }));
  }
  focus() { document.activeElement = this; }
  closest(sel) { for (let n = this; n && n.nodeType === 1; n = n.parentNode) if (matches(n, sel)) return n; return null; }
  matches(sel) { return matches(this, sel); }
  querySelectorAll(sel) { const out = []; walk(this, (n) => { if (n !== this && matches(n, sel, this)) out.push(n); }); return out; }
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
  getContext() { return null; }
}
function makeEvent(type, o = {}) {
  return { type, bubbles: !!o.bubbles, key: o.key, defaultPrevented: false, _stop: false, target: o.target,
    preventDefault() { this.defaultPrevented = true; }, stopPropagation() { this._stop = true; } };
}
function walk(n, f) { for (const c of n.childNodes) if (c.nodeType === 1) { f(c); walk(c, f); } }

// selectors: lists, descendant / child combinators, tag #id .class [a] [a="v"] :not(...) :disabled
function splitTop(s, sep) {
  const out = []; let depth = 0, q = null, cur = '';
  for (const ch of s) {
    if (q) { if (ch === q) q = null; cur += ch; continue; }
    if (ch === '"' || ch === "'") { q = ch; cur += ch; continue; }
    if (ch === '(' || ch === '[') depth++;
    if (ch === ')' || ch === ']') depth--;
    if (depth === 0 && ch === sep) { out.push(cur); cur = ''; continue; }
    cur += ch;
  }
  out.push(cur);
  return out.map((x) => x.trim()).filter(Boolean);
}
function compoundMatch(e, c) {
  const re = /^(\*|[a-zA-Z][\w-]*)|#([\w-]+)|\.([\w-]+)|\[([\w-]+)(?:="([^"]*)")?\]|:not\(((?:[^()]|\([^()]*\))*)\)|:(disabled|checked)/y;
  let i = 0;
  while (i < c.length) {
    re.lastIndex = i;
    const m = re.exec(c);
    if (!m) throw new Error('smoke DOM: unsupported selector ' + c);
    i = re.lastIndex;
    if (m[1] && m[1] !== '*' && e.localName !== m[1].toLowerCase()) return false;
    if (m[2] && e.id !== m[2]) return false;
    if (m[3] && !e.classList.contains(m[3])) return false;
    if (m[4] && (m[5] === undefined ? !e.hasAttribute(m[4]) : e.getAttribute(m[4]) !== m[5])) return false;
    if (m[6] && matches(e, m[6])) return false;
    if (m[7] === 'disabled' && !e.disabled) return false;
    if (m[7] === 'checked' && !e.checked) return false;
  }
  return true;
}
function complexMatch(e, sel, scope) {
  const toks = [];
  let depth = 0, q = null, cur = '';
  const flush = () => { if (cur) toks.push(cur); cur = ''; };
  for (const ch of sel) {
    if (q) { if (ch === q) q = null; cur += ch; continue; }
    if (ch === '"' || ch === "'") { q = ch; cur += ch; continue; }
    if (ch === '(' || ch === '[') depth++;
    if (ch === ')' || ch === ']') depth--;
    if (depth === 0 && /\s/.test(ch)) { flush(); continue; }
    if (depth === 0 && ch === '>') { flush(); toks.push('>'); continue; }
    cur += ch;
  }
  flush();
  const rec = (node, k) => {
    if (!compoundMatch(node, toks[k])) return false;
    if (k === 0) return true;
    if (toks[k - 1] === '>') { const p = node.parentElement; return !!p && p !== scope?.parentNode && rec(p, k - 2); }
    for (let p = node.parentElement; p; p = p.parentElement) if (rec(p, k - 1)) return true;
    return false;
  };
  return rec(e, toks.length - 1);
}
function matches(e, sel, scope) { return splitTop(sel, ',').some((s) => complexMatch(e, s, scope)); }

function parseHTML(src, root) {
  const stack = [root];
  const re = /<!--[\s\S]*?-->|<!doctype[^>]*>|<\/([a-zA-Z][\w-]*)\s*>|<([a-zA-Z][\w-]*)((?:\s+[^\s=>/]+(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+))?)*)\s*(\/?)>|([^<]+)/gi;
  let m;
  while ((m = re.exec(src))) {
    const top = stack[stack.length - 1];
    if (m[1]) {
      const t = m[1].toLowerCase();
      const i = stack.map((x) => x.localName).lastIndexOf(t);
      if (i > 0) stack.length = i;
    } else if (m[2]) {
      const e = new Element(m[2]);
      for (const a of (m[3] || '').matchAll(/([^\s=>/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/g)) {
        e.setAttribute(a[1], (a[2] ?? a[3] ?? a[4] ?? '').replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"'));
      }
      top.appendChild(e);
      if (!m[4] && !VOID.has(e.localName)) stack.push(e);
    } else if (m[5] && stack.length > 1) {
      top.appendChild(new Text(m[5].replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>')));
    }
  }
  check(stack.length === 1, `unclosed elements in index.html: ${stack.slice(1).map((x) => x.localName + (x.id ? '#' + x.id : '')).join(' ')}`);
}

const docRoot = new Element('#document');
parseHTML(html, docRoot);
const htmlEl = docRoot.querySelector('html');
const document = {
  documentElement: htmlEl,
  body: htmlEl.querySelector('body'),
  activeElement: null,
  listeners: {},
  getElementById: (id) => docRoot.querySelector('#' + id),
  querySelector: (s) => docRoot.querySelector(s),
  querySelectorAll: (s) => docRoot.querySelectorAll(s),
  createElement: (t) => new Element(t),
  createElementNS: (ns, t) => new Element(t),
  createTextNode: (d) => new Text(d),
  addEventListener(t, f) { (this.listeners[t] = this.listeners[t] || []).push(f); },
};
document.activeElement = document.body;
const mqls = [];
const window = {
  document,
  devicePixelRatio: 1,
  innerWidth: 1280,
  localStorage: { m: new Map(), getItem(k) { return this.m.has(k) ? this.m.get(k) : null; }, setItem(k, v) { this.m.set(k, String(v)); } },
  matchMedia: (q) => { const l = { media: q, matches: /max-width: 999px/.test(q) ? window.innerWidth <= 999 : false, addEventListener() {} }; mqls.push(l); return l; },
  requestAnimationFrame: (f) => setTimeout(f, 0),
};
const errors = [];
const ctx = vm.createContext({
  window, document, console, setTimeout, clearTimeout, Promise, Math, Map, Set, Object, Array, String, Number, Error, JSON, Proxy,
  getComputedStyle: () => ({ getPropertyValue: () => '' }),
});
window.window = window;
vm.runInContext(mockSrc, ctx, { filename: 'mock-tauri.js' });
ctx.__TAURI__ = window.__TAURI__;
ctx.__mockEmit = window.__mockEmit;
// app.js reports failures to the log as .err lines; collect them as well as thrown errors
process.on('unhandledRejection', (e) => errors.push('unhandled: ' + (e && e.stack || e)));
try { vm.runInContext(appSrc, ctx, { filename: 'app.js' }); } catch (e) { errors.push('app.js threw: ' + e.stack); }

const $ = (id) => document.getElementById(id);
const tick = () => new Promise((r) => setTimeout(r, 5));
const settle = async () => { for (let i = 0; i < 10; i++) await tick(); };
const emit = (n, p) => window.__mockEmit(n, p);
const logErrs = () => $('log').children.filter((c) => c.classList.contains('err') && !/^#3 failed: no disc$/.test(c.textContent)).map((c) => c.textContent);

await settle();
// start-up
check(document.body.dataset.source === 'mock', 'body[data-source] not set');
check($('drives').querySelectorAll('.item.drive').length === 4, 'expected 4 drive cards');
check($('drives').querySelectorAll('.item.drive.current').length === 1, 'expected exactly one current drive');
check($('drive-count').textContent === '4', 'drive count pill');
check($('sb-version').textContent === 'BurnO 0.17.0', 'status version: ' + $('sb-version').textContent);
check($('sb-drives').textContent === '4 drives', 'status drives');
check(!$('sb-source').classList.contains('hidden') && $('sb-source').textContent === 'Simulated drives', 'status source pill');
check($('report-title').textContent === 'Disc in MOCK0', 'details title: ' + $('report-title').textContent);
check($('report-rows').querySelectorAll('.spec').length >= 5, 'disc spec rows');
check($('v-disc').querySelector('.v-fig').textContent === '25.03', 'disc vital figure: ' + $('v-disc').querySelector('.v-fig').textContent);
check($('v-disc').querySelector('.v-cap').textContent === '25.03 GB', 'disc vital cap');
check($('v-drive').querySelector('.v-fig').textContent === 'MOCK0', 'drive vital');
check($('queue').querySelectorAll('.item.task').length === 3, 'queue rows');
check($('queue-count').textContent === '3', 'queue count');
check($('v-queue').querySelector('.v-fig').textContent === '2', 'queue vital: ' + $('v-queue').querySelector('.v-fig').textContent);
check($('burn-cmd').textContent.startsWith('burno'), 'burn preview');
check($('burn-target').textContent === 'To MOCK0', 'burn target: ' + $('burn-target').textContent);
check($('burn-speed').options.length === 4, 'burn speeds from disc info');

// progress events
emit('progress', { id: 2, type: 'stage', stage: 'writing' });
emit('progress', { id: 2, type: 'percent', pct: 42.5 });
for (const x of [4.1, 5.0, 5.8]) emit('progress', { id: 2, type: 'speed', x });
emit('progress', { id: 2, type: 'buffer', host: 98, device: 100 });
emit('progress', { id: 2, type: 'buffer', host: 40, device: 90 });
await settle();
check($('v-speed').querySelector('.v-fig').textContent === '5.8', 'speed vital: ' + $('v-speed').querySelector('.v-fig').textContent);
check($('v-speed').querySelector('.v-sub').textContent === 'Writing · 42.5%', 'speed sub: ' + $('v-speed').querySelector('.v-sub').textContent);
check(!$('v-speed').querySelector('.v-spark').classList.contains('idle'), 'speed sparkline drawn');
check($('v-buffer').querySelector('.v-fig').textContent === '40' && $('v-buffer').querySelector('.v-fig').classList.contains('warn'), 'buffer vital warn');
check($('sb-queue').dataset.state === 'busy' && /#2 · 43%/.test($('sb-queue').textContent), 'status queue: ' + $('sb-queue').textContent);
const row2 = $('queue').querySelector('.item.task[data-state="running"]');
check(row2 && row2.querySelector('.bar').getAttribute('aria-valuenow') === '43', 'progressbar aria');

// tabs
for (const b of document.querySelectorAll('#tabs button[data-tab]')) {
  b.click();
  await settle();
  const t = b.dataset.tab;
  check(document.body.dataset.tab === t, 'body[data-tab] ' + t);
  check($('tab-' + t).classList.contains('on'), 'panel on ' + t);
  check(b.getAttribute('aria-selected') === 'true' && b.tabIndex === 0, 'aria-selected ' + t);
  check($('burn-settings').classList.contains('hidden') === !['data', 'audio', 'image'].includes(t), 'burn panel visibility ' + t);
}
// keyboard on tabs
const tabsNav = $('tabs');
document.querySelector('#tabs button[data-tab="tools"]').focus();
tabsNav.dispatchEvent(makeEvent('keydown', { key: 'ArrowRight', bubbles: true, target: document.activeElement }));
check(document.activeElement?.dataset.tab === 'data', 'ArrowRight wraps to first tab');
tabsNav.dispatchEvent(makeEvent('keydown', { key: 'End', bubbles: true }));
check(document.activeElement?.dataset.tab === 'tools', 'End focuses last tab');
check(document.querySelectorAll('#tabs button[data-tab]').filter((b) => b.tabIndex === 0).length === 1, 'roving tabindex');

// scan: run and finish
document.querySelector('#tabs button[data-tab="scan"]').click();
$('scan-go').click();
await settle();
emit('task', { id: 9, title: 'Quality scan', args: [], state: 'done', error: null });
await settle();

// data list
document.querySelector('#tabs button[data-tab="data"]').click();
await settle();
vm.runInContext("addPaths('data', ['C:\\\\Users\\\\p\\\\Pictures', '/home/p/report.pdf', 'notes.txt'])", ctx);
await settle();
check($('data-list').children.length === 3, 'data rows');
check($('data-list').closest('.drop').classList.contains('has-items'), 'drop has-items');
check($('data-count').textContent === '3 items', 'data count');
const r0 = $('data-list').children[0];
check(r0.querySelector('.f-base').textContent === 'Pictures' && r0.querySelector('.f-dir').textContent === 'C:\\Users\\p', 'path split');
r0.querySelector('button[aria-label="Remove"]').click();
await settle();
check($('data-list').children.length === 2 && $('data-count').textContent === '2 items', 'remove row');
vm.runInContext("addPaths('audio', ['a.flac', 'b.flac'])", ctx);
await settle();
const a0 = $('audio-list').children[0];
check(a0.querySelector('button[aria-label="Move up"]').disabled, 'first track cannot move up');
a0.querySelector('button[aria-label="Move down"]').click();
await settle();
check($('audio-list').children[0].querySelector('.f-base').textContent === 'b.flac', 'reorder tracks');
vm.runInContext("setImage('D:\\\\iso\\\\disc.iso')", ctx);
check($('image-path').closest('.drop').classList.contains('has-items'), 'image has-items');

// drives: tick a second one, click another, info
$('drives').querySelectorAll('.item.drive')[1].querySelector('input').click();
await settle();
check($('burn-target').textContent === 'To MOCK0, MOCK1 (2 drives)', 'burn target 2: ' + $('burn-target').textContent);
check(/2 ticked/.test($('v-drive').querySelector('.v-sub').textContent), 'drive vital ticked');
check($('v-drive').querySelector('.v-fig').textContent === 'MOCK0', 'checkbox does not change the current drive');
$('drives').querySelectorAll('.item.drive')[2].click();
await settle();
check($('drives').querySelectorAll('.item.drive')[2].classList.contains('current'), 'drive click selects');
check($('report-title').textContent === 'Disc in MOCK2', 'title after drive click');
document.querySelector('[data-quick="info"]').click();
await settle();
check($('report-title').textContent === 'Drive MOCK2', 'title after drive info');
check($('report-rows').querySelectorAll('.spec').length >= 4, 'info spec rows');
check($('report-icon').firstElementChild.getAttribute('href') === '#i-drive', 'report icon');

// details pane, dock, tips
$('details-toggle').click();
check(document.body.dataset.details === 'closed' && $('details-toggle').getAttribute('aria-pressed') === 'false', 'details collapse');
$('details-toggle').click();
check(document.body.dataset.details === 'open', 'details reopen');
$('dock-toggle').click();
check(document.body.classList.contains('dock-collapsed') && window.localStorage.getItem('burno.dock') === 'collapsed', 'dock collapse');
$('dock-toggle').click();
$('tips').open = false;
$('tips').dispatchEvent(makeEvent('toggle'));
check(window.localStorage.getItem('burno.tips') === 'closed', 'tips persist');

// task completion
emit('task', { id: 2, title: 'Burn data disc', args: [], state: 'done', error: null });
emit('task', { id: 3, title: 'Rip audio CD', args: [], state: 'failed', error: 'no disc' });
await settle();
check($('v-speed').querySelector('.v-sub').textContent === 'Idle', 'speed idle after finish');
check($('v-speed').querySelector('.v-spark').classList.contains('idle'), 'spark cleared');
check($('sb-queue').dataset.state === 'error', 'status last failed: ' + $('sb-queue').textContent);
check(/1 failed/.test($('v-queue').querySelector('.v-sub').textContent), 'queue vital failed part');
$('clear-done').click();
await settle();
check($('queue').children.length === 0 && $('queue-count').textContent === '', 'clear finished');

// source switch to virtual with no specs
$('source').value = 'virtual';
$('source').dispatchEvent(makeEvent('change'));
await settle();
check($('drives').querySelector('.rail-msg.err'), 'virtual drives hint');
check($('sb-source').textContent === 'Virtual drives', 'status virtual');
check($('v-drive').querySelector('.v-sub').textContent === 'No optical drives', 'drive vital empty');

$('sb-update').click();
check(document.body.dataset.tab === 'tools', 'update pill opens tools');

await settle();
const errLines = logErrs();
check(!errLines.length, 'log errors: ' + errLines.join(' | '));
for (const e of errors) failures.push(e);

if (failures.length) process.exit(1);
console.log(`smoke ok: ${used.size} ids cross-checked, ${ids.length} ids in index.html, start-up, tabs, lists, drives, events`);
