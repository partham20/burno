// Dev-only: screenshots of ../ui with the mock backend. Usage:
//   NODE_PATH=<dir with playwright> node crates/gui/dev/shoot.mjs OUT_DIR   (needs Playwright + Chromium)
import { createRequire } from 'node:module';
import path from 'node:path';
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';

const { chromium } = createRequire(import.meta.url)('playwright'); // NODE_PATH works with require
const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(process.argv[2] || 'shots');
fs.mkdirSync(out, { recursive: true });
const mock = fs.readFileSync(path.join(here, 'mock-tauri.js'), 'utf8');
const url = 'file://' + path.join(here, '..', 'ui', 'index.html');
const browser = await chromium.launch();
for (const scheme of ['dark', 'light']) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 820 }, colorScheme: scheme, deviceScaleFactor: 1 });
  page.on('pageerror', (e) => console.error('pageerror', e.message));
  await page.addInitScript(mock);
  await page.goto(url);
  await page.waitForTimeout(400);
  await page.evaluate(() => {
    window.__mockEmit('progress', { id: 2, type: 'stage', stage: 'writing' });
    window.__mockEmit('progress', { id: 2, type: 'percent', pct: 42.5 });
    window.__mockEmit('progress', { id: 2, type: 'speed', x: 5.8 });
    window.__mockEmit('progress', { id: 2, type: 'buffer', host: 98, device: 100 });
    window.__mockEmit('line', { id: 2, level: 'info', text: 'Writing track 1 of 1' });
    window.__mockEmit('line', { id: 2, level: 'warn', text: 'Drive reported a slower speed than asked' });
  });
  const tabs = process.env.TABS ? process.env.TABS.split(',') : ['data', 'audio', 'image', 'copy', 'read', 'scan', 'erase', 'tools'];
  for (const t of tabs) {
    await page.evaluate((t) => document.querySelector(`[data-tab="${t}"]`)?.click(), t);
    if (t === 'scan') {
      await page.evaluate(() => { document.getElementById('scan-go')?.click(); });
      await page.waitForTimeout(150);
      await page.evaluate(() => window.__mockEmit('task', { id: 9, title: 'Scan', args: [], state: 'done', error: null }));
    }
    await page.waitForTimeout(250);
    await page.screenshot({ path: path.join(out, `${t}-${scheme}.png`) });
  }
  await page.close();
}
await browser.close();
console.log('saved to', out);
