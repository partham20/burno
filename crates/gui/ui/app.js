// BurnO desktop UI. Every action ends up as a `burno` command line run by the Rust queue.
// Layout and visual spec: docs/ui/DESIGN.md.
'use strict';

const T = window.__TAURI__;
const invoke = T.core.invoke;
const dialog = T.dialog;
const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
};
const SVGNS = 'http://www.w3.org/2000/svg';
// <svg class="ic"><use href="#i-NAME"/></svg> from the sprite in index.html
function icon(name, cls) {
  const s = document.createElementNS(SVGNS, 'svg');
  s.setAttribute('class', 'ic' + (cls ? ' ' + cls : ''));
  s.setAttribute('aria-hidden', 'true');
  const u = document.createElementNS(SVGNS, 'use');
  u.setAttribute('href', '#i-' + name);
  s.appendChild(u);
  return s;
}
const FINISHED = ['done', 'failed', 'cancelled'];
const BURN_TABS = ['data', 'audio', 'image'];
const store = {
  get(k) { try { return window.localStorage.getItem(k); } catch (e) { return null; } },
  set(k, v) { try { window.localStorage.setItem(k, v); } catch (e) { /* optional */ } },
};
const mq = (q) => (window.matchMedia ? window.matchMedia(q) : { matches: false, addEventListener() {} });
const NARROW = mq('(max-width: 999px)');

const state = {
  drives: [],
  selected: new Set(), // drive indexes (strings) ticked for burning
  current: null,       // drive index for single-drive actions
  data: [],
  audio: [],
  image: '',
  tab: 'data',
  tasks: new Map(),    // id -> {task, row, bar, stat, prog: {}}
  scans: new Map(),    // task id -> csv path
  out: new Map(),      // task id -> report lines
  media: new Map(),    // drive index -> parsed `media` report (vitals Disc card)
  report: null,        // {cmd, drive, text, error} shown in the details pane
  spark: { speed: [], buffer: [] },
  lastScan: null,      // rows of the last scan CSV
  booted: false,
};

// ---------- log ----------
function log(text, cls) {
  const line = el('div', cls || '', text);
  const box = $('log');
  const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
  box.appendChild(line);
  while (box.childNodes.length > 2000) box.removeChild(box.firstChild);
  if (atEnd) box.scrollTop = box.scrollHeight;
}
function fail(e) {
  log(String(e), 'err');
}

// ---------- drives ----------
async function applySource() {
  const mode = $('source').value;
  document.body.dataset.source = mode;
  $('virt-specs').classList.toggle('hidden', mode !== 'virtual');
  renderStatus();
  const specs = $('virt-specs').value.split(';').map((s) => s.trim()).filter(Boolean);
  if (mode === 'virtual' && specs.length === 0) {
    renderDrives([], 'Add virtual drives: MEDIA:path (cd-r, dvd+r, bd-r, ...) for a blank disc, or an image path for a pressed one, separated by ;');
    return;
  }
  try {
    await invoke('backend_set', { mode, specs });
    await refreshDrives();
  } catch (e) {
    renderDrives([], String(e));
  }
}

async function refreshDrives() {
  try {
    const rows = await invoke('drives');
    renderDrives(rows);
  } catch (e) {
    renderDrives([], String(e));
  }
}

const driveRow = (id) => (id === null || id === undefined ? undefined : state.drives.find((r) => String(r.index) === String(id)));
const stripCode = (m) => String(m || '').replace(/\s*\([0-9A-Fa-f]+h\)\s*$/, '');

function renderDrives(rows, message) {
  state.drives = rows;
  const box = $('drives');
  const hadFocus = box.contains(document.activeElement) && document.activeElement.classList.contains('drive');
  box.replaceChildren();
  if (message) box.appendChild(el('div', 'item rail-msg err', message));
  if (!rows.length && !message) {
    const m = el('div', 'item rail-msg empty');
    m.append(icon('drive', 'lg'), el('span', '', 'No optical drives found'));
    box.appendChild(m);
  }
  const ids = new Set(rows.map((r) => String(r.index)));
  for (const s of [...state.selected]) if (!ids.has(s)) state.selected.delete(s);
  if (!ids.has(state.current)) state.current = rows.length ? String(rows[0].index) : null;
  if (state.current && state.selected.size === 0) state.selected.add(state.current);
  // forget disc reports of drives that went away or whose medium changed
  for (const [k, v] of [...state.media]) {
    const r = driveRow(k);
    if (!r || r.medium !== v.rowMedium) state.media.delete(k);
  }
  for (const r of rows) {
    const id = String(r.index);
    const cur = id === state.current;
    const item = el('div', 'item drive' + (cur ? ' current' : '') + (r.error ? ' err' : ''));
    item.setAttribute('role', 'option');
    item.setAttribute('aria-selected', String(cur));
    item.tabIndex = 0;
    const cb = el('input');
    cb.type = 'checkbox';
    cb.checked = state.selected.has(id);
    cb.title = 'Burn on this drive (tick several to burn copies in parallel)';
    cb.setAttribute('aria-label', `Burn on ${r.name}`);
    cb.onclick = (ev) => {
      ev.stopPropagation();
      cb.checked ? state.selected.add(id) : state.selected.delete(id);
      updatePreview();
      renderVitals();
      renderStatus();
    };
    const tile = el('span', 'd-tile');
    tile.appendChild(icon(r.error ? 'warn' : 'drive', 'lg'));
    const model = `${r.vendor || ''} ${r.product || ''}`.trim();
    const body = el('div', 'd-body');
    const name = el('span', 'name', r.name);
    name.title = r.name;
    const dm = el('span', 'd-model', model);
    dm.title = model;
    const sub = el('div', 'sub');
    if (r.error) sub.textContent = r.error;
    else sub.appendChild(el('span', 'chip', r.medium));
    body.append(name, dm, sub);
    item.append(cb, tile, body);
    const choose = () => {
      const refocus = box.contains(document.activeElement);
      state.current = id;
      renderDrives(state.drives);
      if (refocus) box.querySelector('.item.drive.current')?.focus();
      quick('media', 'drive');
    };
    item.onclick = choose;
    item.onkeydown = (ev) => {
      if (ev.target === cb) return;
      if (ev.key === 'Enter' || ev.key === ' ') {
        ev.preventDefault();
        choose();
      }
    };
    box.appendChild(item);
  }
  if (hadFocus) box.querySelector('.item.drive.current')?.focus();
  for (const sel of document.querySelectorAll('.drive-select')) {
    const keep = sel.value;
    sel.replaceChildren(...rows.map((r) => {
      const o = el('option', '', `${r.name} ${r.product}`.trim());
      o.value = String(r.index);
      return o;
    }));
    if (keep && ids.has(keep)) sel.value = keep;
  }
  $('drive-count').textContent = rows.length ? String(rows.length) : '';
  updatePreview();
  renderVitals();
  renderStatus();
}

function currentDrive() {
  if (state.current === null) throw new Error('choose a drive');
  return state.current;
}

function setMedia(drive, text) {
  state.media.set(String(drive), Object.assign(parseReport(text), { rowMedium: driveRow(drive)?.medium }));
}

// `from`: 'button' (a quick button) or 'drive' (a click on a drive card) opens the details pane.
async function quick(cmd, from) {
  const report = cmd === 'media' || cmd === 'info';
  let drive = null;
  try {
    drive = currentDrive();
    const text = await invoke('quick', { cmd, drive });
    if (report) {
      $('media').textContent = text;
      state.report = { cmd, drive, text, error: false };
    }
    if (cmd === 'media') {
      setMedia(drive, text);
      fillSpeeds(text);
    }
    if (cmd === 'eject' || cmd === 'load') setTimeout(refreshDrives, 800);
  } catch (e) {
    $('media').textContent = String(e);
    state.report = { cmd, drive, text: String(e), error: true };
    if (cmd === 'media' && drive !== null) state.media.set(String(drive), { failed: true, rowMedium: driveRow(drive)?.medium });
  }
  if (report || state.report?.error) renderReport();
  if (report && (from === 'button' || (from === 'drive' && NARROW.matches))) setDetails(true);
  renderVitals();
}

// Re-read the active drive's disc after a job, so the Disc card is not stale.
async function refreshMedia() {
  const d = state.current;
  if (d === null) return;
  try {
    const text = await invoke('quick', { cmd: 'media', drive: d });
    setMedia(d, text);
    if (state.report?.cmd === 'media' && String(state.report.drive) === String(d)) {
      $('media').textContent = text;
      state.report = { cmd: 'media', drive: d, text, error: false };
      renderReport();
    }
  } catch (e) {
    state.media.set(String(d), { failed: true, rowMedium: driveRow(d)?.medium });
  }
  renderVitals();
}

function fillSpeeds(mediaText) {
  const sel = $('burn-speed');
  const keep = sel.value;
  const line = mediaText.split('\n').find((l) => l.startsWith('Speeds'));
  const speeds = line ? line.replace(/^Speeds\s+/, '').split(/\s+/).map((s) => s.replace(/x$/, '')).filter((s) => +s > 0) : [];
  sel.replaceChildren(el('option', '', 'Maximum'));
  sel.firstChild.value = '';
  for (const s of speeds) {
    const o = el('option', '', s + 'x');
    o.value = s;
    sel.appendChild(o);
  }
  if ([...sel.options].some((o) => o.value === keep)) sel.value = keep;
  updatePreview();
}

// ---------- reports (details pane) ----------
const REPORT_KEYS = ['Vendor data', 'Media ID', 'Book type', 'Layer 0', 'Medium', 'Status', 'Sessions', 'ATIP', 'Used', 'Free',
  'Speeds', 'Drive', 'Vendor', 'Product', 'Revision', 'Interface', 'Serial', 'Ready'].sort((a, b) => b.length - a.length);

// Header lines of a `burno media` / `burno info` report (up to the first blank line) by key, plus section counts.
function parseReport(text) {
  const lines = String(text).split(/\r?\n/);
  const k = {};
  for (const l of lines) {
    if (!l.trim()) break;
    const key = REPORT_KEYS.find((x) => l.startsWith(x + ' '));
    if (key) k[key] = l.slice(key.length).trim();
  }
  const count = (head, skip) => {
    const j = lines.findIndex((l) => l.trim() === head);
    if (j < 0) return null;
    let n = 0;
    for (let i = j + 1 + skip; i < lines.length && /^\s+\S/.test(lines[i]); i++) if (!/^\s+\(/.test(lines[i])) n++;
    return n;
  };
  const blocks = (v) => (v && /^\d+/.test(v) ? parseInt(v, 10) : null);
  const inBrackets = (v) => (v && /\(([^)]*)\)/.test(v) ? v.match(/\(([^)]*)\)/)[1] : null);
  return {
    k,
    usedBlocks: blocks(k.Used), freeBlocks: blocks(k.Free),
    usedText: inBrackets(k.Used), freeText: inBrackets(k.Free),
    tracks: count('Tracks:', 1), profiles: count('Profiles (* = current):', 0), features: count('Features (* = current):', 0),
    warnings: lines.filter((l) => /^warning:/i.test(l)).map((l) => l.replace(/^warning:\s*/i, '')),
  };
}

const plural = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;
const gb = (b) => (b * 2048 / 1e9).toFixed(2) + ' GB';

function mediaSpecs(p) {
  const k = p.k, s = [];
  if (k.Medium) {
    const code = (k.Medium.match(/\(([0-9A-Fa-f]+h)\)\s*$/) || [])[1];
    s.push({ ic: 'disc', c: '--m-disc', label: 'Medium', value: stripCode(k.Medium), sub: [code, k['Book type']].filter(Boolean).join(' · ') });
  }
  if (k.Status) {
    const ses = k.Sessions ? k.Sessions.replace(/^(\d+)\s*/, (m, n) => `${plural(+n, 'session')} `) : '';
    s.push({ ic: 'clock', c: '--m-buffer', label: 'Status', value: k.Status, sub: ses });
  }
  if (k.Free || k.Used) {
    const total = (p.usedBlocks || 0) + (p.freeBlocks || 0);
    s.push({
      ic: 'layers', c: '--m-disc', label: 'Space',
      value: k.Free ? `${p.freeText || gb(p.freeBlocks || 0)} free` : 'No free space',
      sub: [p.usedText && `Used ${p.usedText}`, p.freeBlocks !== null && `${p.freeBlocks} blocks`].filter(Boolean).join(' · '),
      bar: total ? (p.usedBlocks || 0) / total * 100 : (k.Used ? 100 : 0),
    });
  }
  if (k.Speeds) s.push({ ic: 'gauge', c: '--m-speed', label: 'Write speeds', value: k.Speeds });
  if (k['Media ID']) s.push({ ic: 'tag', c: '--m-queue', label: 'Media ID', value: k['Media ID'] });
  if (k['Layer 0']) s.push({ ic: 'layers', c: '--m-drive', label: 'Layer break', value: k['Layer 0'] });
  if (k.ATIP) s.push({ ic: 'info', c: '--m-drive', label: 'ATIP', value: k.ATIP });
  if (p.tracks !== null) s.push({ ic: 'list', c: '--m-queue', label: 'Tracks', value: plural(p.tracks, 'track'), sub: 'See raw report' });
  return s;
}

function infoSpecs(p) {
  const k = p.k, s = [];
  if (k.Drive) s.push({ ic: 'drive', c: '--m-drive', label: 'Drive', value: k.Drive });
  if (k.Vendor || k.Product) {
    s.push({ ic: 'tag', c: '--m-drive', label: 'Model', value: `${k.Vendor || ''} ${k.Product || ''}`.trim(),
      sub: [k.Revision && `Revision ${k.Revision}`, k['Vendor data']].filter(Boolean).join(' · ') });
  }
  if (k.Interface) s.push({ ic: 'plug', c: '--m-buffer', label: 'Interface', value: k.Interface, sub: k.Serial ? `Serial ${k.Serial}` : '' });
  if (k.Medium) s.push({ ic: 'disc', c: '--m-disc', label: 'Medium', value: k.Medium });
  if (k.Ready) {
    const no = /^no/i.test(k.Ready);
    s.push({ ic: no ? 'warn' : 'check', c: no ? '--danger' : '--m-buffer', label: 'Ready', value: k.Ready, bad: no });
  }
  if (p.profiles !== null || p.features !== null) {
    s.push({ ic: 'list', c: '--m-queue', label: 'Capabilities',
      value: `${plural(p.profiles || 0, 'profile')} · ${plural(p.features || 0, 'feature')}`, sub: 'See raw report' });
  }
  return s;
}

function specRow(s) {
  const row = el('div', 'spec');
  const tile = el('span', 'tile');
  tile.style.setProperty('--c', `var(${s.c})`);
  tile.appendChild(icon(s.ic, 'lg'));
  const body = el('div');
  body.append(el('div', 's-label', s.label), el('div', 's-value' + (s.bad ? ' bad' : ''), s.value));
  if (s.sub) body.appendChild(el('div', 's-sub', s.sub));
  if (s.bar !== undefined) {
    const b = el('div', 'v-bar');
    const f = el('div');
    f.style.width = Math.max(0, Math.min(100, s.bar)).toFixed(1) + '%';
    b.appendChild(f);
    body.appendChild(b);
  }
  row.append(tile, body);
  return row;
}

function infobar(kind, text) {
  const b = el('div', 'infobar ' + kind);
  b.append(icon('warn'), el('span', '', text));
  return b;
}

function renderReport() {
  const rep = state.report;
  const rows = $('report-rows');
  rows.replaceChildren();
  const name = rep && rep.drive !== null ? (driveRow(rep.drive)?.name ?? rep.drive) : null;
  $('report-title').textContent = !rep || name === null ? 'Disc' : rep.cmd === 'media' ? `Disc in ${name}` : `Drive ${name}`;
  $('report-icon').firstElementChild.setAttribute('href', rep && rep.cmd !== 'media' ? '#i-drive' : '#i-disc');
  if (!rep) {
    const e = el('div', 'spec-empty');
    e.append(icon('disc', 'lg'), el('span', '', 'Pick a drive, then Disc info.'));
    rows.appendChild(e);
    return;
  }
  if (rep.error) {
    rows.appendChild(infobar('err', rep.text));
    return;
  }
  const p = parseReport(rep.text);
  for (const w of p.warnings) rows.appendChild(infobar('warn', w));
  const specs = rep.cmd === 'media' ? mediaSpecs(p) : rep.cmd === 'info' ? infoSpecs(p) : [];
  for (const s of specs) rows.appendChild(specRow(s));
  if (!specs.length) $('raw-report').open = true;
}

// ---------- vitals strip and status bar ----------
function runningTask() {
  for (const r of state.tasks.values()) if (r.task?.state === 'running') return r;
  return null;
}

// Progress of a task as one entry: the active drive's, else the mean of the drives that report.
function pickProg(r) {
  const all = Object.entries(r.prog);
  if (!all.length) return null;
  const row = driveRow(state.current);
  const hit = all.find(([d]) => d && row && (d === row.name || d === String(row.index)));
  if (hit || all.length === 1) return Object.assign({ n: all.length }, (hit || all[0])[1]);
  const mean = (vs) => (vs.length ? vs.reduce((a, b) => a + b, 0) / vs.length : null);
  const vals = all.map(([, v]) => v);
  return {
    n: all.length,
    stage: vals[0].stage,
    pct: mean(vals.map((v) => v.pct)),
    x: mean(vals.filter((v) => v.x > 0).map((v) => v.x)) || 0,
    host: mean(vals.filter((v) => v.host != null).map((v) => v.host)),
    dev: mean(vals.filter((v) => v.dev != null).map((v) => v.dev)),
  };
}

function setVital(id, o) {
  const v = $(id);
  const fig = o.fig === undefined ? '—' : String(o.fig);
  const f = v.querySelector('.v-fig');
  f.textContent = fig;
  f.className = 'v-fig' + (fig.length > 5 ? ' long' : '') + (o.figCls ? ' ' + o.figCls : '');
  v.querySelector('.v-unit').textContent = o.unit || '';
  v.querySelector('.v-cap').textContent = o.cap || '';
  const sub = v.querySelector('.v-sub');
  const parts = [].concat(o.sub === undefined ? [] : o.sub);
  sub.replaceChildren(...parts.map((p) => (typeof p === 'string' ? document.createTextNode(p) : el('span', p.cls, p.t))));
  const label = v.querySelector('.v-label').textContent;
  v.title = [`${label}: ${fig}${o.unit ? ' ' + o.unit : ''}`, sub.textContent, o.cap].filter(Boolean).join(' · ');
  const bar = v.querySelector('.v-bar > div');
  if (bar) bar.style.width = (o.bar || 0).toFixed(1) + '%';
}

function drawSpark(id, samples, max) {
  const svg = $(id).querySelector('.v-spark');
  const line = svg.querySelector('polyline');
  if (samples.length < 2) {
    svg.classList.add('idle');
    line.setAttribute('points', '0,34 120,34');
    return;
  }
  svg.classList.remove('idle');
  const m = max || Math.max(1, ...samples);
  line.setAttribute('points', samples.map((v, i) =>
    `${(i * 120 / 59).toFixed(1)},${(34 - Math.max(0, Math.min(v, m)) / m * 32).toFixed(1)}`).join(' '));
}

const cap1 = (s) => (s ? s.charAt(0).toUpperCase() + s.slice(1) : '');

function renderVitals() {
  const row = driveRow(state.current);
  // Drive
  if (!row) setVital('v-drive', { sub: 'No optical drives' });
  else {
    const model = `${row.vendor || ''} ${row.product || ''}`.trim();
    const n = state.selected.size;
    setVital('v-drive', {
      fig: row.name,
      cap: row.revision ? `rev ${row.revision}` : '',
      sub: row.error ? { t: row.error, cls: 'bad' } : model + (n > 1 ? ` · ${n} ticked` : ''),
    });
  }
  // Disc
  const m = row ? state.media.get(String(row.index)) : null;
  const maxSpeed = m && m.k && m.k.Speeds ? m.k.Speeds.split(/\s+/)[0] : '';
  if (!row) setVital('v-disc', {});
  else if (!m) setVital('v-disc', { sub: stripCode(row.medium) });
  else if (m.failed) setVital('v-disc', { sub: 'No disc info' });
  else {
    const total = (m.usedBlocks || 0) + (m.freeBlocks || 0);
    let fig = '0', unit = 'GB free';
    if (m.k.Free) {
      const [a, b] = String(m.freeText || gb(m.freeBlocks || 0)).split(/\s+/);
      fig = a;
      unit = `${b || 'GB'} free`;
    }
    setVital('v-disc', {
      fig, unit,
      sub: [stripCode(m.k.Medium), m.k.Status].filter(Boolean).join(' · '),
      cap: total ? gb(total) : '',
      bar: total ? (m.usedBlocks || 0) / total * 100 : (m.k.Used && !m.k.Free ? 100 : 0),
    });
  }
  // Speed and buffer of the running task
  const r = runningTask();
  const p = r ? pickProg(r) : null;
  if (!r) setVital('v-speed', { sub: 'Idle', cap: maxSpeed });
  else {
    setVital('v-speed', {
      fig: p && p.x ? p.x.toFixed(1) : '—',
      unit: p && p.x ? 'x' : '',
      cap: maxSpeed,
      sub: p ? `${cap1(p.stage) || 'Working'} · ${(p.pct || 0).toFixed(1)}%${p.n > 1 ? ` · ${p.n} drives` : ''}` : r.task.title,
    });
  }
  drawSpark('v-speed', state.spark.speed);
  if (!r) setVital('v-buffer', { sub: 'No job running' });
  else if (!p || p.host == null) setVital('v-buffer', { sub: 'No buffer data', cap: '100%' });
  else {
    setVital('v-buffer', {
      fig: Math.round(p.host), unit: '%', cap: '100%',
      figCls: p.host < 20 ? 'bad' : p.host < 50 ? 'warn' : '',
      sub: p.dev != null ? `Drive ${Math.round(p.dev)}%` : 'Host buffer',
    });
  }
  drawSpark('v-buffer', state.spark.buffer, 100);
  // Queue
  let R = 0, Q = 0, F = 0, D = 0;
  for (const t of state.tasks.values()) {
    const s = t.task?.state;
    if (s === 'running') R++;
    else if (s === 'queued') Q++;
    else if (s === 'failed') F++;
    else if (s === 'done' || s === 'cancelled') D++;
  }
  const failed = F ? [' · ', { t: `${F} failed`, cls: 'bad' }] : [];
  setVital('v-queue', {
    fig: R + Q, unit: 'active', cap: D ? `${D} done` : '',
    sub: R + Q ? [`${R} running · ${Q} queued`, ...failed] : [D + F ? `${D + F} finished` : 'Nothing queued', ...failed],
  });
}

let vitalsQueued = false;
function scheduleVitals() {
  if (vitalsQueued) return;
  vitalsQueued = true;
  const go = () => { vitalsQueued = false; renderVitals(); renderStatus(); };
  window.requestAnimationFrame ? window.requestAnimationFrame(go) : setTimeout(go, 16);
}

const meanPct = (r) => {
  const all = Object.values(r.prog);
  return all.length ? all.reduce((s, v) => s + v.pct, 0) / all.length : 0;
};

function renderStatus() {
  const n = state.drives.length;
  $('sb-drives').textContent = n ? plural(n, 'drive') : 'No drives';
  $('sb-ticked').textContent = `${state.selected.size} ticked for burning`;
  $('sb-ticked').classList.toggle('hidden', n === 0);
  const mode = document.body.dataset.source;
  const src = mode === 'mock' ? 'Simulated drives' : mode === 'virtual' ? 'Virtual drives' : '';
  $('sb-source').textContent = src;
  $('sb-source').classList.toggle('hidden', !src);
  const q = $('sb-queue');
  const r = runningTask();
  let text = 'Idle', st = 'idle';
  const queued = [...state.tasks.values()].filter((t) => t.task?.state === 'queued').length;
  if (r) {
    text = `${r.task.title} #${r.task.id} · ${Math.round(meanPct(r))}%`;
    st = 'busy';
  } else if (queued) {
    text = `${queued} queued`;
    st = 'busy';
  } else {
    let last = null;
    for (const t of state.tasks.values()) if (FINISHED.includes(t.task?.state) && (!last || t.endSeq > last.endSeq)) last = t;
    if (last && last.task.state === 'failed') { text = 'Last job failed'; st = 'error'; }
  }
  q.dataset.state = st;
  q.querySelector('.txt').textContent = text;
  q.title = text;
}

// ---------- file lists ----------
function splitPath(p) {
  const t = String(p).replace(/[\\/]+$/, '');
  const k = Math.max(t.lastIndexOf('/'), t.lastIndexOf('\\'));
  return k < 0 ? { base: String(p), dir: '' } : { base: t.slice(k + 1) || t, dir: t.slice(0, k) };
}

function renderList(boxId, items, onChange, reorder) {
  const box = $(boxId);
  box.replaceChildren();
  // keep keyboard focus on the same action after the list is rebuilt
  const after = (index, label) => () => {
    onChange();
    const r = box.children[Math.min(index, box.children.length - 1)];
    const b = r && (r.querySelector(`button[aria-label="${label}"]:not(:disabled)`) || r.querySelector('button:not(:disabled)'));
    if (b) b.focus();
  };
  const btn = (ic, label, run, disabled) => {
    const b = el('button', 'btn icon sm');
    b.title = label;
    b.setAttribute('aria-label', label);
    b.appendChild(icon(ic));
    b.disabled = disabled;
    b.onclick = run;
    return b;
  };
  items.forEach((p, i) => {
    const it = el('div', 'item');
    if (reorder) it.appendChild(el('span', 'no', String(i + 1).padStart(2, '0')));
    const { base, dir } = splitPath(p);
    const name = el('span', 'name');
    name.title = p;
    name.appendChild(el('span', 'f-base', base));
    if (dir) name.appendChild(el('span', 'f-dir', dir));
    it.appendChild(name);
    if (reorder) {
      const up = after(i - 1, 'Move up');
      const dn = after(i + 1, 'Move down');
      it.append(
        btn('up', 'Move up', () => { [items[i - 1], items[i]] = [items[i], items[i - 1]]; up(); }, i === 0),
        btn('down', 'Move down', () => { [items[i + 1], items[i]] = [items[i], items[i + 1]]; dn(); }, i === items.length - 1),
      );
    }
    const rm = after(i, 'Remove');
    it.appendChild(btn('x', 'Remove', () => { items.splice(i, 1); rm(); }, false));
    box.appendChild(it);
  });
  box.closest('.drop')?.classList.toggle('has-items', items.length > 0);
}
const renderData = () => {
  renderList('data-list', state.data, renderData, false);
  $('data-count').textContent = state.data.length ? plural(state.data.length, 'item') : '';
  updatePreview();
};
const renderAudio = () => {
  renderList('audio-list', state.audio, renderAudio, true);
  $('audio-count').textContent = state.audio.length ? plural(state.audio.length, 'track') : '';
  updatePreview();
};
function setImage(p) {
  state.image = p || '';
  $('image-path').textContent = state.image || 'No image chosen';
  $('image-path').title = state.image;
  $('image-path').closest('.drop')?.classList.toggle('has-items', !!state.image);
  updatePreview();
}

function addPaths(target, paths) {
  if (!paths || !paths.length) return;
  if (target === 'image') return setImage(paths[0]);
  const list = target === 'audio' ? state.audio : state.data;
  for (const p of paths) if (!list.includes(p)) list.push(p);
  target === 'audio' ? renderAudio() : renderData();
}

async function pick(opts) {
  const r = await dialog.open(opts);
  if (r === null || r === undefined) return [];
  return Array.isArray(r) ? r : [r];
}

// ---------- projects ----------
const num = (id) => { const v = $(id).value.trim(); return v === '' ? null : Number(v); };
const str = (id) => { const v = $(id).value.trim(); return v === '' ? null : v; };
const chk = (id) => $(id).checked;

function burnSettings() {
  return {
    drives: [...state.selected].sort((a, b) => a - b),
    speed: num('burn-speed'),
    test: chk('burn-test'),
    verify: chk('burn-verify'),
    tao: chk('burn-tao'),
    no_opc: chk('burn-no-opc'),
    no_bufe: chk('burn-no-bufe'),
    overburn: chk('burn-overburn'),
    layer_break: num('burn-layer'),
  };
}

function dataProject() {
  return {
    kind: 'data',
    label: str('data-label'),
    paths: state.data,
    udf: str('data-udf'),
    no_joliet: chk('data-no-joliet'),
    video: str('data-video'),
    boot: str('data-boot'),
    efi: str('data-efi'),
    keep_folder: chk('data-keep-folder'),
    multisession: chk('data-multisession'),
  };
}

function currentProject() {
  let project;
  if (state.tab === 'audio') {
    project = {
      kind: 'audio',
      tracks: state.audio,
      gap: num('audio-gap') ?? 2,
      cd_text: chk('audio-cdtext'),
      title: str('audio-title'),
      performer: str('audio-performer'),
      mcn: str('audio-mcn'),
    };
  } else if (state.tab === 'image') {
    project = { kind: 'image', image: state.image };
  } else {
    project = dataProject();
  }
  return { burno: 1, project, burn: burnSettings() };
}

function applyProject(f) {
  const p = f.project, b = f.burn || {};
  const set = (id, v) => { $(id).value = v ?? ''; };
  if (p.kind === 'data') {
    state.data = [...(p.paths || [])];
    set('data-label', p.label); set('data-udf', p.udf || ''); set('data-video', p.video || '');
    set('data-boot', p.boot); set('data-efi', p.efi);
    $('data-no-joliet').checked = !!p.no_joliet;
    $('data-keep-folder').checked = !!p.keep_folder;
    $('data-multisession').checked = !!p.multisession;
    renderData();
  } else if (p.kind === 'audio') {
    state.audio = [...(p.tracks || [])];
    set('audio-gap', p.gap ?? 2); set('audio-title', p.title); set('audio-performer', p.performer); set('audio-mcn', p.mcn);
    $('audio-cdtext').checked = !!p.cd_text;
    renderAudio();
  } else if (p.kind === 'image') {
    setImage(p.image);
  }
  $('burn-verify').checked = b.verify !== false;
  $('burn-test').checked = !!b.test;
  $('burn-tao').checked = !!b.tao;
  $('burn-no-opc').checked = !!b.no_opc;
  $('burn-no-bufe').checked = !!b.no_bufe;
  $('burn-overburn').checked = !!b.overburn;
  set('burn-layer', b.layer_break);
  if (b.speed) {
    const sel = $('burn-speed');
    if (![...sel.options].some((o) => o.value === String(b.speed))) {
      const o = el('option', '', b.speed + 'x');
      o.value = String(b.speed);
      sel.appendChild(o);
    }
    sel.value = String(b.speed);
  }
  if (b.drives && b.drives.length) {
    const known = new Set(state.drives.map((r) => String(r.index)));
    const ok = b.drives.filter((d) => known.has(String(d)));
    if (ok.length) state.selected = new Set(ok.map(String));
    renderDrives(state.drives);
  }
  showTab(p.kind);
}

async function updatePreview() {
  const tgt = $('burn-target');
  const names = [...state.selected].sort((a, b) => a - b).map((id) => driveRow(id)?.name ?? id);
  tgt.textContent = names.length ? `To ${names.join(', ')}${names.length > 1 ? ` (${names.length} drives)` : ''}` : 'No drive ticked';
  tgt.classList.toggle('err', !names.length);
  tgt.title = tgt.textContent;
  const c = $('burn-cmd');
  if (!BURN_TABS.includes(state.tab)) return;
  const showErr = (bad) => {
    c.parentElement.classList.toggle('err', bad);
    c.parentElement.querySelector('use')?.setAttribute('href', bad ? '#i-warn' : '#i-term');
  };
  try {
    c.textContent = await invoke('preview', { project: currentProject() });
    c.classList.remove('err');
    showErr(false);
  } catch (e) {
    c.textContent = String(e);
    c.classList.add('err');
    showErr(true);
  }
}

// ---------- queue ----------
async function enqueue(title, args) {
  try {
    const id = await invoke('enqueue', { title, args });
    log(`#${id} ${title}: ${await invoke('command_line', { args })}`, 'cmdline');
    return id;
  } catch (e) {
    fail(e);
    return null;
  }
}

function taskRow(t) {
  let r = state.tasks.get(t.id);
  if (!r) {
    const row = el('div', 'item task');
    const name = el('span', 'name', `#${t.id} ${t.title}`);
    name.title = name.textContent;
    const st = el('span', 'state');
    const bar = el('div', 'bar');
    bar.setAttribute('role', 'progressbar');
    bar.setAttribute('aria-valuemin', '0');
    bar.setAttribute('aria-valuemax', '100');
    bar.setAttribute('aria-valuenow', '0');
    bar.setAttribute('aria-label', name.textContent);
    bar.appendChild(el('div'));
    const stat = el('span', 'stat');
    const cancel = el('button', 'btn subtle sm', 'Cancel');
    cancel.title = 'Cancel';
    cancel.onclick = () => invoke('cancel', { id: t.id });
    row.append(name, st, bar, stat, cancel);
    $('queue').appendChild(row);
    r = { row, st, bar: bar.firstChild, stat, cancel, prog: {} };
    state.tasks.set(t.id, r);
  }
  return r;
}

function setBar(r, pct) {
  r.bar.style.width = pct.toFixed(1) + '%';
  r.bar.parentElement.setAttribute('aria-valuenow', String(Math.round(pct)));
}

function updateQueueCount() {
  $('queue-count').textContent = state.tasks.size ? String(state.tasks.size) : '';
}

let endSeq = 0;
function onTask(t) {
  const r = taskRow(t);
  const prev = r.task?.state;
  r.task = t;
  r.row.dataset.state = t.state;
  r.st.textContent = t.state;
  r.st.className = 'state ' + t.state;
  const finished = FINISHED.includes(t.state);
  r.cancel.disabled = finished;
  if (t.state === 'done') setBar(r, 100);
  if (finished && !FINISHED.includes(prev)) r.endSeq = ++endSeq; // order in which jobs finished
  if (finished) {
    r.stat.textContent = t.error || '';
    r.stat.title = r.stat.textContent;
    if (t.state === 'failed') log(`#${t.id} failed: ${t.error}`, 'err');
    else if (t.state === 'cancelled') log(`#${t.id} cancelled`, 'warn');
    else log(`#${t.id} done`, 'info');
    if (state.scans.has(t.id)) drawScan(t);
    const fresh = state.booted;
    refreshDrives().then(() => (fresh ? refreshMedia() : null));
  }
  if (prev === 'running' && t.state !== 'running') state.spark = { speed: [], buffer: [] };
  updateQueueCount();
  scheduleVitals();
}

function onProgress(m) {
  const r = state.tasks.get(m.id);
  if (!r) return;
  const key = m.drive || '';
  const p = r.prog[key] || (r.prog[key] = { stage: '', pct: 0, x: 0, buf: '', host: null, dev: null });
  if (m.type === 'stage') { p.stage = m.stage; p.pct = 0; }
  if (m.type === 'percent') p.pct = m.pct;
  if (m.type === 'speed') p.x = m.x;
  if (m.type === 'buffer') {
    p.buf = `buf ${m.host}%` + (m.device != null ? ` drv ${m.device}%` : '');
    p.host = m.host;
    p.dev = m.device != null ? m.device : null;
  }
  const all = Object.entries(r.prog);
  const avg = all.reduce((s, [, v]) => s + v.pct, 0) / all.length;
  setBar(r, avg);
  r.stat.textContent = all.map(([d, v]) =>
    `${d ? d + ' ' : ''}${v.stage} ${v.pct.toFixed(1)}%${v.x ? ' ' + v.x.toFixed(1) + 'x' : ''}${v.buf ? ' ' + v.buf : ''}`).join(' | ');
  r.stat.title = r.stat.textContent;
  if ((m.type === 'speed' || m.type === 'buffer') && r.task?.state === 'running' && r === runningTask()) {
    const cur = pickProg(r);
    const push = (arr, v) => { arr.push(v); if (arr.length > 60) arr.shift(); };
    if (m.type === 'speed' && cur) push(state.spark.speed, cur.x || 0);
    if (m.type === 'buffer' && cur && cur.host != null) push(state.spark.buffer, cur.host);
  }
  scheduleVitals();
}

function onLine(m) {
  if (m.level === 'out') {
    if (!state.out.has(m.id)) state.out.set(m.id, []);
    state.out.get(m.id).push(m.text);
  }
  log(`#${m.id} ${m.level === 'warn' ? 'warning: ' : ''}${m.text}`, m.level === 'out' ? '' : m.level);
}

// ---------- scan chart ----------
async function drawScan(t) {
  const path = state.scans.get(t.id);
  state.scans.delete(t.id);
  $('scan-summary').textContent = (state.out.get(t.id) || []).join('\n') || (t.error || '');
  if (t.state !== 'done') return;
  let text;
  try { text = await invoke('read_csv', { path }); } catch (e) { return fail(e); }
  // lba, blocks, c2_bytes, c2_sectors, unreadable, speed_x
  state.lastScan = text.trim().split('\n').slice(1).map((l) => l.split(',').map(Number));
  paintScan();
}

// Draws state.lastScan (or just the frame) in 900x300 units, sharp at the screen's pixel ratio, in token colours.
function paintScan() {
  const rows = state.lastScan || [];
  const cv = $('scan-chart');
  const ctx = cv.getContext && cv.getContext('2d');
  if (!ctx) return;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const W = 900, H = 300, L = 44, R = 44, Tp = 12, B = 24;
  cv.width = W * dpr;
  cv.height = H * dpr;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, W, H);
  const css = getComputedStyle(document.documentElement);
  const tok = (n) => css.getPropertyValue(n).trim();
  ctx.lineWidth = 1;
  ctx.strokeStyle = tok('--chart-grid');
  ctx.strokeRect(L + 0.5, Tp + 0.5, W - L - R, H - Tp - B);
  if (!rows.length) return;
  const lba0 = rows[0][0], lba1 = rows[rows.length - 1][0] + rows[rows.length - 1][1];
  const xs = (lba) => L + (lba - lba0) / Math.max(1, lba1 - lba0) * (W - L - R);
  const speeds = rows.map((r) => (isFinite(r[5]) ? r[5] : 0));
  const maxX = Math.max(1, ...speeds) * 1.1;
  const maxC2 = Math.max(1, ...rows.map((r) => r[3]));
  const ys = (v, m) => H - B - v / m * (H - Tp - B);
  ctx.fillStyle = tok('--chart-ink');
  ctx.font = `11px ${tok('--font') || 'system-ui'}`;
  for (let i = 0; i <= 4; i++) {
    const v = maxX * i / 4, y = ys(v, maxX);
    if (i > 0 && i < 4) {
      ctx.beginPath(); ctx.moveTo(L, Math.round(y) + 0.5); ctx.lineTo(W - R, Math.round(y) + 0.5); ctx.stroke();
    }
    ctx.fillText(v.toFixed(0) + 'x', 4, y + 4);
    if (maxC2 >= 4 || i % 4 === 0) ctx.fillText(Math.round(maxC2 * i / 4), W - R + 4, y + 4);
  }
  ctx.fillText(`LBA ${lba0}`, L, H - 6);
  ctx.fillText(`${lba1}`, W - R - 40, H - 6);
  const c2 = tok('--chart-c2'), bad = tok('--chart-bad');
  for (const r of rows) {
    const x0 = xs(r[0]), x1 = Math.max(x0 + 1, xs(r[0] + r[1]));
    if (r[3] > 0) { ctx.fillStyle = c2; ctx.fillRect(x0, ys(r[3], maxC2), x1 - x0, H - B - ys(r[3], maxC2)); }
    if (r[4] > 0) { ctx.globalAlpha = 0.35; ctx.fillStyle = bad; ctx.fillRect(x0, Tp, x1 - x0, H - Tp - B); ctx.globalAlpha = 1; }
  }
  ctx.strokeStyle = tok('--chart-speed'); ctx.lineWidth = 1.5; ctx.lineJoin = 'round'; ctx.beginPath();
  rows.forEach((r, i) => { const x = xs(r[0] + r[1] / 2), y = ys(speeds[i], maxX); i ? ctx.lineTo(x, y) : ctx.moveTo(x, y); });
  ctx.stroke(); ctx.lineWidth = 1;
}

// ---------- tabs ----------
const tabButtons = () => [...document.querySelectorAll('#tabs button[data-tab]')];

function showTab(name) {
  state.tab = name;
  document.body.dataset.tab = name;
  for (const b of tabButtons()) {
    const on = b.dataset.tab === name;
    b.classList.toggle('on', on);
    b.setAttribute('aria-selected', String(on));
    b.tabIndex = on ? 0 : -1;
  }
  for (const t of document.querySelectorAll('.tab')) t.classList.toggle('on', t.id === 'tab-' + name);
  $('burn-settings').classList.toggle('hidden', !BURN_TABS.includes(name));
  updatePreview();
}

// ---------- details pane and dock ----------
function detailsOpen() {
  const d = document.body.dataset.details;
  return d ? d === 'open' : !NARROW.matches;
}
function setDetails(open) {
  document.body.dataset.details = open ? 'open' : 'closed';
  syncDetails();
}
function syncDetails() {
  $('details-toggle').setAttribute('aria-pressed', String(detailsOpen()));
}
function setDock(collapsed) {
  document.body.classList.toggle('dock-collapsed', collapsed);
  const b = $('dock-toggle');
  b.setAttribute('aria-pressed', String(collapsed));
  b.setAttribute('aria-label', collapsed ? 'Expand queue and log' : 'Collapse queue and log');
  b.title = collapsed ? 'Expand' : 'Collapse';
  store.set('burno.dock', collapsed ? 'collapsed' : 'open');
}

// ---------- wiring ----------
function on(id, ev, f) {
  $(id).addEventListener(ev, (...a) => {
    try {
      const r = f(...a);
      if (r && r.catch) r.catch(fail);
    } catch (e) {
      fail(e.message || e);
    }
  });
}

function wire() {
  on('source', 'change', applySource);
  on('virt-specs', 'change', applySource);
  on('refresh', 'click', refreshDrives);
  for (const b of document.querySelectorAll('[data-quick]')) b.onclick = () => quick(b.dataset.quick, 'button');
  for (const b of tabButtons()) b.onclick = () => showTab(b.dataset.tab);
  on('tabs', 'keydown', (ev) => {
    const bs = tabButtons();
    const i = bs.indexOf(document.activeElement);
    if (i < 0) return;
    const j = { ArrowRight: (i + 1) % bs.length, ArrowLeft: (i - 1 + bs.length) % bs.length, Home: 0, End: bs.length - 1 }[ev.key];
    if (j === undefined) return;
    ev.preventDefault();
    bs.forEach((b, k) => { b.tabIndex = k === j ? 0 : -1; });
    bs[j].focus();
  });
  for (const e of document.querySelectorAll('#tab-data input, #tab-data select, #tab-audio input, #burn-settings input, #burn-settings select')) {
    e.addEventListener('change', updatePreview);
  }

  on('details-toggle', 'click', () => setDetails(!detailsOpen()));
  on('details-close', 'click', () => { setDetails(false); $('details-toggle').focus(); });
  document.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape' && NARROW.matches && detailsOpen()) {
      setDetails(false);
      $('details-toggle').focus();
    }
  });
  NARROW.addEventListener('change', syncDetails);
  on('dock-toggle', 'click', () => setDock(!document.body.classList.contains('dock-collapsed')));
  on('tips', 'toggle', () => store.set('burno.tips', $('tips').open ? 'open' : 'closed'));
  on('sb-update', 'click', () => showTab('tools'));
  mq('(prefers-color-scheme: dark)').addEventListener('change', paintScan);

  on('data-add-files', 'click', async () => addPaths('data', await pick({ multiple: true })));
  on('data-add-folder', 'click', async () => addPaths('data', await pick({ multiple: true, directory: true })));
  on('data-clear', 'click', () => { state.data = []; renderData(); });
  on('audio-add', 'click', async () => addPaths('audio', await pick({ multiple: true, filters: [{ name: 'Audio', extensions: ['wav', 'flac', 'mp3', 'ogg'] }] })));
  on('audio-clear', 'click', () => { state.audio = []; renderAudio(); });
  on('image-browse', 'click', async () => addPaths('image', await pick({ filters: [{ name: 'Disc images', extensions: ['iso', 'img', 'cue', 'nrg', 'mds', 'ccd'] }] })));

  on('burn-go', 'click', async () => {
    const f = currentProject();
    if (f.burn.test === false && !(await dialog.ask(`Burn on ${f.burn.drives.length} drive(s)? This writes to the disc.`, { title: 'BurnO', kind: 'warning' }))) return;
    try {
      const line = await invoke('preview', { project: f });
      const id = await invoke('enqueue_project', { project: f });
      log(`#${id} ${line}`, 'cmdline');
    } catch (e) { fail(e); }
  });

  on('save-project', 'click', async () => {
    const path = await dialog.save({ filters: [{ name: 'BurnO project', extensions: ['burno'] }] });
    if (!path) return;
    try { await invoke('save_project', { path, project: currentProject() }); log(`Saved ${path}`, 'info'); } catch (e) { fail(e); }
  });
  on('open-project', 'click', async () => {
    const [path] = await pick({ filters: [{ name: 'BurnO project', extensions: ['burno'] }] });
    if (!path) return;
    try { applyProject(await invoke('load_project', { path })); log(`Opened ${path}`, 'info'); } catch (e) { fail(e); }
  });

  on('copy-go', 'click', () => {
    const a = ['copy', $('copy-from').value, $('copy-to').value];
    if (num('copy-speed')) a.push('--speed', String(num('copy-speed')));
    if (str('copy-keep')) a.push('--keep-image', str('copy-keep'));
    enqueue('Copy disc', a);
  });

  on('read-browse', 'click', async () => { const p = await dialog.save({ filters: [{ name: 'ISO image', extensions: ['iso'] }] }); if (p) $('read-out').value = p; });
  on('read-go', 'click', () => {
    if (!str('read-out')) return fail('choose where to save the ISO');
    const a = ['read', currentDrive(), str('read-out')];
    if (chk('read-skip')) a.push('--skip-errors');
    enqueue('Read to ISO', a);
  });
  on('dump-browse', 'click', async () => { const p = await dialog.save({ filters: [{ name: 'CD image', extensions: ['cue', 'ccd', 'mds', 'nrg', 'iso'] }] }); if (p) $('dump-out').value = p; });
  on('dump-go', 'click', () => {
    if (!str('dump-out')) return fail('choose where to save the image');
    const a = ['dump', currentDrive(), str('dump-out')];
    if (chk('dump-sub')) a.push('--sub');
    enqueue('Dump CD image', a);
  });
  on('rip-browse', 'click', async () => { const [p] = await pick({ directory: true }); if (p) $('rip-dir').value = p; });
  on('rip-go', 'click', () => {
    if (!str('rip-dir')) return fail('choose a folder for the tracks');
    const a = ['rip', currentDrive(), str('rip-dir'), '--format', $('rip-format').value, '--offset', str('rip-offset') || 'auto'];
    if (str('rip-tracks')) a.push('--tracks', str('rip-tracks'));
    if (!chk('rip-ar')) a.push('--no-accuraterip');
    enqueue('Rip audio CD', a);
  });

  on('scan-go', 'click', async () => {
    try {
      const csv = await invoke('scan_csv_path');
      const a = ['scan', currentDrive(), '--csv', csv];
      if (num('scan-speed')) a.push('--speed', String(num('scan-speed')));
      if (chk('scan-noc2')) a.push('--no-c2');
      $('scan-summary').textContent = 'Scanning…';
      const id = await enqueue('Quality scan', a);
      if (id !== null) state.scans.set(id, csv);
    } catch (e) { fail(e); }
  });

  const wipe = async (cmd, what) => {
    try {
      const d = currentDrive();
      if (!(await dialog.ask(`${what} the disc in drive ${d}? Everything on it is lost.`, { title: 'BurnO', kind: 'warning' }))) return;
      const a = [cmd, d];
      if (chk('erase-full')) a.push('--full');
      enqueue(`${what} disc`, a);
    } catch (e) { fail(e); }
  };
  on('erase-go', 'click', () => wipe('erase', 'Erase'));
  on('format-go', 'click', () => wipe('format', 'Format'));

  on('verify-browse', 'click', async () => { const [p] = await pick({ filters: [{ name: 'ISO image', extensions: ['iso', 'img'] }] }); if (p) $('verify-image').value = p; });
  on('verify-go', 'click', () => {
    if (!str('verify-image')) return fail('choose an image');
    enqueue('Verify disc', ['verify', currentDrive(), str('verify-image')]);
  });
  on('hash-disc', 'click', () => enqueue('Checksums of the disc', ['hash', currentDrive()]));
  on('hash-file', 'click', async () => { const [p] = await pick({}); if (p) enqueue('Checksums of a file', ['hash', p]); });
  on('conv-in-browse', 'click', async () => { const [p] = await pick({ filters: [{ name: 'CD image', extensions: ['cue', 'ccd', 'mds', 'nrg'] }] }); if (p) $('conv-in').value = p; });
  on('conv-out-browse', 'click', async () => { const p = await dialog.save({ filters: [{ name: 'CD image', extensions: ['cue', 'ccd', 'mds', 'nrg', 'iso'] }] }); if (p) $('conv-out').value = p; });
  on('conv-go', 'click', () => {
    if (!str('conv-in') || !str('conv-out')) return fail('choose input and output');
    enqueue('Convert image', ['convert', str('conv-in'), str('conv-out')]);
  });
  on('mkiso-go', 'click', async () => {
    const out = await dialog.save({ filters: [{ name: 'ISO image', extensions: ['iso'] }] });
    if (!out) return;
    try {
      const id = await invoke('enqueue_mkiso', { project: { burno: 1, project: dataProject(), burn: burnSettings() }, out });
      log(`#${id} Make ISO ${out}`, 'cmdline');
    } catch (e) { fail(e); }
  });

  on('clear-done', 'click', async () => {
    await invoke('clear_finished');
    for (const [id, r] of state.tasks) {
      if (FINISHED.includes(r.task?.state)) { r.row.remove(); state.tasks.delete(id); state.out.delete(id); }
    }
    updateQueueCount();
    scheduleVitals();
  });
  on('clear-log', 'click', () => $('log').replaceChildren());

  // drag and drop from the file manager
  T.event.listen('tauri://drag-enter', () => document.querySelector(`#tab-${state.tab} .drop`)?.classList.add('over'));
  T.event.listen('tauri://drag-leave', () => document.querySelectorAll('.drop').forEach((d) => d.classList.remove('over')));
  T.event.listen('tauri://drag-drop', (e) => {
    document.querySelectorAll('.drop').forEach((d) => d.classList.remove('over'));
    const paths = e.payload.paths || [];
    if (paths.length === 1 && paths[0].toLowerCase().endsWith('.burno')) {
      invoke('load_project', { path: paths[0] }).then(applyProject, fail);
    } else if (BURN_TABS.includes(state.tab)) {
      addPaths(state.tab, paths);
    } else {
      showTab('data');
      addPaths('data', paths);
    }
  });

  // Explorer menu, .burno double-click, or a second start of the app
  T.event.listen('launch', () => takeLaunch().catch(fail));

  on('upd-check', 'click', async () => {
    $('upd-msg').textContent = 'Checking…';
    $('upd-install').classList.add('hidden');
    try {
      const u = await invoke('update_check');
      $('upd-msg').textContent = u ? `BurnO ${u.version} is available. ${u.notes || ''}` : 'This is the newest version.';
      $('upd-install').classList.toggle('hidden', !u);
      $('sb-update').classList.toggle('hidden', !u);
    } catch (e) {
      $('upd-msg').textContent = String(e);
    }
  });
  on('upd-install', 'click', async () => {
    if ([...state.tasks.values()].some((r) => ['queued', 'running'].includes(r.task?.state))) return log('Wait for the queue to finish before updating.', 'warn');
    if (!(await dialog.ask('Download, check the signature, install and restart BurnO?', { title: 'Update BurnO' }))) return;
    $('upd-msg').textContent = 'Downloading…';
    await invoke('update_install');
  });

  T.event.listen('task', (e) => onTask(e.payload));
  T.event.listen('progress', (e) => onProgress(e.payload));
  T.event.listen('line', (e) => onLine(e.payload));
}

async function takeLaunch() {
  for (const l of await invoke('launch_take')) {
    if (l.kind === 'project') applyProject(await invoke('load_project', { path: l.paths }));
    else if (l.kind === 'image') { showTab('image'); setImage(l.paths); }
    else if (l.kind === 'data') { showTab('data'); addPaths('data', l.paths); }
  }
}

async function start() {
  if (store.get('burno.dock') === 'collapsed') setDock(true);
  if (store.get('burno.tips') === 'closed') $('tips').open = false;
  wire();
  syncDetails();
  renderReport();
  paintScan();
  const [mode, specs] = await invoke('backend_get');
  $('source').value = mode;
  document.body.dataset.source = mode;
  $('virt-specs').value = specs.join('; ');
  $('virt-specs').classList.toggle('hidden', mode !== 'virtual');
  await refreshDrives();
  if (state.current) quick('media');
  for (const t of await invoke('tasks')) onTask(t);
  state.booted = true;
  renderData();
  renderAudio();
  showTab('data');
  const u = await invoke('update_info');
  $('upd-ver').textContent = `BurnO ${u.version}${u.portable ? ' (portable)' : ''}`;
  $('sb-version').textContent = $('upd-ver').textContent;
  await takeLaunch();
}

start().catch(fail);
