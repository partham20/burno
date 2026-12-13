// BurnO desktop UI. Every action ends up as a `burno` command line run by the Rust queue.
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
  $('virt-specs').classList.toggle('hidden', mode !== 'virtual');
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

function renderDrives(rows, message) {
  state.drives = rows;
  const box = $('drives');
  box.replaceChildren();
  if (message) box.appendChild(el('div', 'item err', message));
  if (!rows.length && !message) box.appendChild(el('div', 'item', 'No optical drives found'));
  const ids = new Set(rows.map((r) => String(r.index)));
  for (const s of [...state.selected]) if (!ids.has(s)) state.selected.delete(s);
  if (!ids.has(state.current)) state.current = rows.length ? String(rows[0].index) : null;
  if (state.current && state.selected.size === 0) state.selected.add(state.current);
  for (const r of rows) {
    const id = String(r.index);
    const item = el('div', 'item' + (r.error ? ' err' : ''));
    const cb = el('input');
    cb.type = 'checkbox';
    cb.checked = state.selected.has(id);
    cb.title = 'Burn on this drive (tick several to burn copies in parallel)';
    cb.onclick = (ev) => {
      ev.stopPropagation();
      cb.checked ? state.selected.add(id) : state.selected.delete(id);
      updatePreview();
    };
    const name = el('span', 'name', `${r.name}  ${r.vendor} ${r.product}`.trim());
    if (id === state.current) name.style.fontWeight = '600';
    item.append(cb, name, el('div', 'sub', r.error ? r.error : `Disc: ${r.medium}`));
    item.onclick = () => {
      state.current = id;
      renderDrives(state.drives);
      quick('media');
    };
    box.appendChild(item);
  }
  for (const sel of document.querySelectorAll('.drive-select')) {
    const keep = sel.value;
    sel.replaceChildren(...rows.map((r) => {
      const o = el('option', '', `${r.name} ${r.product}`.trim());
      o.value = String(r.index);
      return o;
    }));
    if (keep && ids.has(keep)) sel.value = keep;
  }
  updatePreview();
}

function currentDrive() {
  if (state.current === null) throw new Error('choose a drive');
  return state.current;
}

async function quick(cmd) {
  try {
    const text = await invoke('quick', { cmd, drive: currentDrive() });
    if (cmd === 'media' || cmd === 'info') $('media').textContent = text;
    if (cmd === 'media') fillSpeeds(text);
    if (cmd === 'eject' || cmd === 'load') setTimeout(refreshDrives, 800);
  } catch (e) {
    $('media').textContent = String(e);
  }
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

// ---------- file lists ----------
function renderList(boxId, items, onChange, reorder) {
  const box = $(boxId);
  box.replaceChildren();
  items.forEach((p, i) => {
    const it = el('div', 'item');
    if (reorder) it.appendChild(el('span', '', String(i + 1).padStart(2, '0')));
    it.appendChild(el('span', 'name', p)).title = p;
    if (reorder) {
      const up = el('button', '', '↑');
      up.disabled = i === 0;
      up.onclick = () => { [items[i - 1], items[i]] = [items[i], items[i - 1]]; onChange(); };
      const dn = el('button', '', '↓');
      dn.disabled = i === items.length - 1;
      dn.onclick = () => { [items[i + 1], items[i]] = [items[i], items[i + 1]]; onChange(); };
      it.append(up, dn);
    }
    const rm = el('button', '', '✕');
    rm.title = 'Remove';
    rm.onclick = () => { items.splice(i, 1); onChange(); };
    it.appendChild(rm);
    box.appendChild(it);
  });
}
const renderData = () => { renderList('data-list', state.data, renderData, false); updatePreview(); };
const renderAudio = () => { renderList('audio-list', state.audio, renderAudio, true); updatePreview(); };
function setImage(p) {
  state.image = p || '';
  $('image-path').textContent = state.image || 'No image chosen';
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
  const c = $('burn-cmd');
  if (!['data', 'audio', 'image'].includes(state.tab)) return;
  try {
    c.textContent = await invoke('preview', { project: currentProject() });
    c.classList.remove('err');
  } catch (e) {
    c.textContent = String(e);
    c.classList.add('err');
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
    const row = el('div', 'item');
    const name = el('span', 'name', `#${t.id} ${t.title}`);
    const st = el('span', 'state');
    const bar = el('div', 'bar');
    bar.appendChild(el('div'));
    const stat = el('span', 'stat');
    const cancel = el('button', '', 'Cancel');
    cancel.onclick = () => invoke('cancel', { id: t.id });
    row.append(name, st, bar, stat, cancel);
    $('queue').appendChild(row);
    r = { row, st, bar: bar.firstChild, stat, cancel, prog: {} };
    state.tasks.set(t.id, r);
  }
  return r;
}

function onTask(t) {
  const r = taskRow(t);
  r.task = t;
  r.st.textContent = t.state;
  r.st.className = 'state ' + t.state;
  const finished = ['done', 'failed', 'cancelled'].includes(t.state);
  r.cancel.disabled = finished;
  if (t.state === 'done') r.bar.style.width = '100%';
  if (finished) {
    r.stat.textContent = t.error || '';
    if (t.state === 'failed') log(`#${t.id} failed: ${t.error}`, 'err');
    else if (t.state === 'cancelled') log(`#${t.id} cancelled`, 'warn');
    else log(`#${t.id} done`, 'info');
    if (state.scans.has(t.id)) drawScan(t);
    refreshDrives();
  }
}

function onProgress(m) {
  const r = state.tasks.get(m.id);
  if (!r) return;
  const key = m.drive || '';
  const p = r.prog[key] || (r.prog[key] = { stage: '', pct: 0, x: 0, buf: '' });
  if (m.type === 'stage') { p.stage = m.stage; p.pct = 0; }
  if (m.type === 'percent') p.pct = m.pct;
  if (m.type === 'speed') p.x = m.x;
  if (m.type === 'buffer') p.buf = `buf ${m.host}%` + (m.device != null ? ` drv ${m.device}%` : '');
  const all = Object.entries(r.prog);
  const avg = all.reduce((s, [, v]) => s + v.pct, 0) / all.length;
  r.bar.style.width = avg.toFixed(1) + '%';
  r.stat.textContent = all.map(([d, v]) =>
    `${d ? d + ' ' : ''}${v.stage} ${v.pct.toFixed(1)}%${v.x ? ' ' + v.x.toFixed(1) + 'x' : ''}${v.buf ? ' ' + v.buf : ''}`).join(' | ');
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
  const rows = text.trim().split('\n').slice(1).map((l) => l.split(',').map(Number));
  // lba, blocks, c2_bytes, c2_sectors, unreadable, speed_x
  const cv = $('scan-chart');
  const ctx = cv.getContext('2d');
  const W = cv.width, H = cv.height, L = 44, R = 44, Tp = 12, B = 24;
  ctx.clearRect(0, 0, W, H);
  if (!rows.length) return;
  const lba0 = rows[0][0], lba1 = rows[rows.length - 1][0] + rows[rows.length - 1][1];
  const xs = (lba) => L + (lba - lba0) / Math.max(1, lba1 - lba0) * (W - L - R);
  const speeds = rows.map((r) => (isFinite(r[5]) ? r[5] : 0));
  const maxX = Math.max(1, ...speeds) * 1.1;
  const maxC2 = Math.max(1, ...rows.map((r) => r[3]));
  const ys = (v, m) => H - B - v / m * (H - Tp - B);
  ctx.strokeStyle = '#8888'; ctx.fillStyle = getComputedStyle(document.body).color; ctx.font = '11px system-ui';
  ctx.beginPath(); ctx.moveTo(L, Tp); ctx.lineTo(L, H - B); ctx.lineTo(W - R, H - B); ctx.lineTo(W - R, Tp); ctx.stroke();
  for (let i = 0; i <= 4; i++) {
    const v = maxX * i / 4, y = ys(v, maxX);
    ctx.fillText(v.toFixed(0) + 'x', 4, y + 4);
    if (maxC2 >= 4 || i % 4 === 0) ctx.fillText(Math.round(maxC2 * i / 4), W - R + 4, y + 4);
  }
  ctx.fillText(`LBA ${lba0}`, L, H - 6);
  ctx.fillText(`${lba1}`, W - R - 40, H - 6);
  for (const r of rows) {
    const x0 = xs(r[0]), x1 = Math.max(x0 + 1, xs(r[0] + r[1]));
    if (r[3] > 0) { ctx.fillStyle = '#b7791f'; ctx.fillRect(x0, ys(r[3], maxC2), x1 - x0, H - B - ys(r[3], maxC2)); }
    if (r[4] > 0) { ctx.fillStyle = '#c0392b'; ctx.fillRect(x0, Tp, x1 - x0, H - Tp - B); }
  }
  ctx.strokeStyle = '#2a7ab9'; ctx.lineWidth = 1.5; ctx.beginPath();
  rows.forEach((r, i) => { const x = xs(r[0] + r[1] / 2), y = ys(speeds[i], maxX); i ? ctx.lineTo(x, y) : ctx.moveTo(x, y); });
  ctx.stroke(); ctx.lineWidth = 1;
}

// ---------- tabs ----------
function showTab(name) {
  state.tab = name;
  for (const b of document.querySelectorAll('#tabs button')) b.classList.toggle('on', b.dataset.tab === name);
  for (const t of document.querySelectorAll('.tab')) t.classList.toggle('on', t.id === 'tab-' + name);
  $('burn-settings').classList.toggle('hidden', !['data', 'audio', 'image'].includes(name));
  updatePreview();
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
  for (const b of document.querySelectorAll('[data-quick]')) b.onclick = () => quick(b.dataset.quick);
  for (const b of document.querySelectorAll('#tabs button')) b.onclick = () => showTab(b.dataset.tab);
  for (const e of document.querySelectorAll('#tab-data input, #tab-data select, #tab-audio input, #burn-settings input, #burn-settings select')) {
    e.addEventListener('change', updatePreview);
  }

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
      if (['done', 'failed', 'cancelled'].includes(r.task?.state)) { r.row.remove(); state.tasks.delete(id); state.out.delete(id); }
    }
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
    } else if (['data', 'audio', 'image'].includes(state.tab)) {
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
  wire();
  const [mode, specs] = await invoke('backend_get');
  $('source').value = mode;
  $('virt-specs').value = specs.join('; ');
  $('virt-specs').classList.toggle('hidden', mode !== 'virtual');
  await refreshDrives();
  if (state.current) quick('media');
  for (const t of await invoke('tasks')) onTask(t);
  renderData();
  renderAudio();
  showTab('data');
  const u = await invoke('update_info');
  $('upd-ver').textContent = `BurnO ${u.version}${u.portable ? ' (portable)' : ''}`;
  await takeLaunch();
}

start().catch(fail);
