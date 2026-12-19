// Dev-only stand-in for window.__TAURI__ so the UI in ../ui can be opened in a plain browser
// (layout work and screenshots). Not shipped: tauri.conf.json serves only ../ui.
(() => {
  const listeners = {};
  const drives = [
    { index: 0, name: 'MOCK0', vendor: 'BURNO', product: 'MOCK BD-RE', revision: '0.01', medium: 'BD-R SRM (0041h)', error: null },
    { index: 1, name: 'MOCK1', vendor: 'BURNO', product: 'MOCK DVD-RW', revision: '0.01', medium: 'none', error: null },
    { index: 2, name: 'MOCK2', vendor: 'BURNO', product: 'MOCK DVD-RW', revision: '0.01', medium: 'CD-ROM (0008h)', error: null },
    { index: 3, name: 'MOCK3', vendor: 'BURNO', product: 'MOCK DVD-RW', revision: '0.01', medium: 'DVD+R (001Bh)', error: null },
  ];
  const media = 'Medium     BD-R SRM (0041h)\nStatus     empty\nSessions   1 (last: empty)\nMedia ID   VERBAT/IMe rev 0\nFree       12219392 blocks (25.03 GB)\nSpeeds     6x 4x 2x\n\nTracks:\n  no  s  mode   start      size       state\n   1  1  data          0  12219392  blank';
  const info = 'Drive      MOCK0  (mock:0)\nVendor     BURNO\nProduct    MOCK BD-RE\nRevision   0.01\nInterface  Serial ATAPI\nReady      yes';
  const tasks = [
    { id: 1, title: 'Burn data disc', args: [], state: 'done', error: null },
    { id: 2, title: 'Burn data disc', args: [], state: 'running', error: null },
    { id: 3, title: 'Rip audio CD', args: [], state: 'queued', error: null },
  ];
  const csv = (() => {
    let s = 'lba,blocks,c2_bytes,c2_sectors,unreadable,speed_x\n';
    for (let i = 0; i < 300; i++) {
      const lba = i * 1000;
      const sp = 4 + 20 * (i / 300) + Math.sin(i / 9);
      const c2 = i > 180 && i < 200 ? Math.round(Math.random() * 30) : 0;
      s += `${lba},1000,${c2 * 294},${c2},${i === 250 ? 3 : 0},${sp.toFixed(2)}\n`;
    }
    return s;
  })();
  const handlers = {
    backend_get: () => ['mock', []],
    backend_set: () => null,
    drives: () => drives,
    quick: ({ cmd }) => (cmd === 'info' ? info : cmd === 'media' ? media : ''),
    tasks: () => tasks,
    update_info: () => ({ version: '0.17.0', enabled: true, portable: false }),
    launch_take: () => [],
    preview: () => 'burno burn 0 --verify "D:\\Photos\\2026" --label PHOTOS_2026',
    command_line: () => 'burno …',
    enqueue: () => 9, enqueue_project: () => 9, enqueue_mkiso: () => 9,
    cancel: () => true, clear_finished: () => null,
    scan_csv_path: () => '/tmp/scan.csv', read_csv: () => csv,
    save_project: () => null, load_project: () => ({}),
    update_check: () => null, update_install: () => null,
  };
  window.__TAURI__ = {
    core: { invoke: async (cmd, args) => { const h = handlers[cmd]; if (!h) throw new Error('mock: no ' + cmd); return h(args || {}); } },
    dialog: { open: async () => null, save: async () => null, ask: async () => true, message: async () => null },
    event: { listen: async (n, f) => { (listeners[n] = listeners[n] || []).push(f); return () => {}; } },
  };
  // Test hook: emit('progress', {...}) etc.
  window.__mockEmit = (n, payload) => (listeners[n] || []).forEach((f) => f({ payload }));
})();
