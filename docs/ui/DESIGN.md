# BurnO desktop UI — design spec (v2)

Scope: a visual and structural redesign of `crates/gui/ui` (`index.html`, `style.css`, small edits to `app.js`).
Still plain HTML/CSS/JS, no build step, no external assets, no network. CSP stays
`default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:` — so: no inline `<script>`, no
`on*=` attributes, no web fonts, no icon fonts. `data:` URIs are allowed for CSS images only.

Visual reference: the Argus task manager (Windows 11 Fluent look). Inspiration only — every icon, the mark,
all CSS and markup here are our own. Do not copy Argus code, assets, icons, logo or name.

---

## 1. Design goals

1. **Looks native on Windows 11**: neutral window background, translucent "layer" cards with hairline strokes,
   one blue accent, Segoe UI Variable, 4–8px radii, quiet hover fills.
2. **State at a glance**: a vitals strip answers "which drive, what disc, how fast, is the buffer healthy,
   what is queued" without opening anything.
3. **One obvious primary action per tab** (accent button); destructive actions are visibly different (danger).
4. **Two drive roles are made explicit**: the *active* drive (highlighted; used by Disc info, Read, Scan,
   Erase, Tools) versus drives *ticked for burning* (checkbox; used by Burn).
5. **Nothing lost**: every id, hook, control and feature of the current UI stays (section 6).
6. **Works at 820×560**; keyboard-complete; WCAG AA contrast; honours reduced motion.

---

## 2. Design tokens

Put all of this at the top of `style.css`. Dark values override in `@media (prefers-color-scheme: dark)`.
Two ink-3 values differ from the reference palette on purpose (the originals fail 4.5:1 for small text).

```css
:root {
  color-scheme: light dark;

  /* fonts — Windows first, then Linux/macOS fallbacks */
  --font: "Segoe UI Variable Text", "Segoe UI", system-ui, "Noto Sans", "Cantarell", sans-serif;
  --font-display: "Segoe UI Variable Display", "Segoe UI Variable Text", "Segoe UI", system-ui, "Noto Sans", sans-serif;
  --font-mono: "Cascadia Mono", "Cascadia Code", Consolas, ui-monospace, "DejaVu Sans Mono", monospace;

  /* type scale: size / line-height / weight */
  --t-caption: 12px;   /* 16px lh, 400 — labels, secondary lines, pills, log */
  --t-body: 13px;      /* 18px lh, 400 — default */
  --t-strong: 13px;    /* 18px lh, 600 — values, active tab, button labels on accent */
  --t-subtitle: 14px;  /* 20px lh, 600 — card titles, section titles */
  --t-metric: 20px;    /* 26px lh, 400, --font-display — long vitals figures */
  --t-title: 26px;     /* 32px lh, 600, --font-display — details pane title */
  --t-figure: 34px;    /* 38px lh, 300, --font-display — vitals figure */

  /* spacing scale (4px base; --u is the layout unit) */
  --s1: 4px; --s2: 8px; --s3: 12px; --u: 16px; --s5: 20px; --s6: 24px;

  /* radii */
  --r-sm: 4px;   /* inputs, buttons, checks, chips inside rows */
  --r-md: 6px;   /* list rows, icon tiles (8px for the 36px tile: --r-lg) */
  --r-lg: 8px;   /* cards, panels, drop zone, flyout */
  --r-pill: 999px;

  /* layout */
  --topbar-h: 48px; --tabs-h: 40px; --vitals-h: 92px; --dock-h: 168px; --status-h: 28px;
  --rail-w: 248px; --details-w: 320px; --gap: 8px; --edge: 12px;
  --ctl-h: 32px;       /* inputs, selects, buttons */
  --ctl-h-sm: 24px;    /* row buttons in lists, dock head buttons */
  --ind-w: 16px; --ind-h: 3px;   /* active tab indicator */

  /* motion */
  --ease-out: cubic-bezier(0.1, 0.9, 0.2, 1);
  --t-fast: 83ms; --t-med: 167ms; --t-slow: 250ms;

  /* ---------- light ---------- */
  --window-bg: #f3f3f3;
  --layer: rgb(255 255 255 / 0.5);          /* cards */
  --layer-strong: rgb(255 255 255 / 0.78);  /* raised: burn panel, selected drive card */
  --layer-solid: #fbfbfb;                   /* opaque: flyout details pane, sticky headers */
  --control: rgb(255 255 255 / 0.72);       /* input / button fill */
  --control-hover: rgb(250 250 250 / 0.55);
  --control-checked: #ffffff;
  --hover: rgb(0 0 0 / 0.04);
  --hover-strong: rgb(0 0 0 / 0.06);
  --press: rgb(0 0 0 / 0.07);
  --stroke: rgb(0 0 0 / 0.075);             /* hairlines, card borders */
  --stroke-strong: rgb(0 0 0 / 0.14);       /* control borders, chart grid */
  --stroke-control-bottom: rgb(0 0 0 / 0.45); /* bottom edge of text inputs (Fluent) */
  --ink: #1b1c22;
  --ink-2: #5b5f6d;
  --ink-3: #666a7a;                         /* placeholders, disabled-ish captions; still >= 4.5:1 */
  --accent: #0067c0;
  --accent-hover: #1975c5;
  --accent-press: #3183ca;
  --accent-text: #005eaf;                   /* accent used as text/link/log command line */
  --accent-tint: rgb(0 103 192 / 0.10);     /* drop zone over, selected rows */
  --on-accent: #ffffff;
  --danger: #c42b1c;
  --danger-hover: #b02518;
  --danger-tint: rgb(196 43 28 / 0.08);
  --on-danger: #ffffff;
  --ok: #0f7b0f;
  --ok-tint: rgb(15 123 15 / 0.10);
  --warn: #8a5700;                          /* warning as text */
  --warn-tint: rgb(194 122 0 / 0.14);
  --neutral-tint: rgb(0 0 0 / 0.055);       /* neutral pills/chips */
  /* metric colours (dots, sparklines, bars, icon tiles — not body text) */
  --m-drive: #0a8bbd;
  --m-disc: #6a52ec;
  --m-speed: #c27a00;
  --m-buffer: #1f9d55;
  --m-queue: #d6336c;
  --scroll-thumb: rgb(0 0 0 / 0.22);
  --scroll-thumb-hover: rgb(0 0 0 / 0.38);
  --shadow-flyout: 0 8px 28px rgb(0 0 0 / 0.14), 0 0 0 1px var(--stroke);
  --chev: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12' fill='none' stroke='%235b5f6d' stroke-width='1.5' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='M2.75 4.5 6 7.75 9.25 4.5'/%3E%3C/svg%3E");

  /* chart aliases (scan chart + legend) */
  --chart-speed: var(--m-drive);
  --chart-c2: var(--m-speed);
  --chart-bad: var(--danger);
  --chart-grid: var(--stroke-strong);
  --chart-ink: var(--ink-2);
}

@media (prefers-color-scheme: dark) {
  :root {
    --window-bg: #202020;
    --layer: rgb(255 255 255 / 0.035);
    --layer-strong: rgb(255 255 255 / 0.06);
    --layer-solid: #2b2b2b;
    --control: rgb(255 255 255 / 0.06);
    --control-hover: rgb(255 255 255 / 0.085);
    --control-checked: rgb(255 255 255 / 0.12);
    --hover: rgb(255 255 255 / 0.045);
    --hover-strong: rgb(255 255 255 / 0.08);
    --press: rgb(255 255 255 / 0.03);
    --stroke: rgb(255 255 255 / 0.07);
    --stroke-strong: rgb(255 255 255 / 0.12);
    --stroke-control-bottom: rgb(255 255 255 / 0.54);
    --ink: #f1f2f6;
    --ink-2: #a9adbb;
    --ink-3: #868a98;
    --accent: #4cc2ff;
    --accent-hover: #47b1e8;
    --accent-press: #42a1d2;
    --accent-text: #6fcfff;
    --accent-tint: rgb(76 194 255 / 0.12);
    --on-accent: #00213b;
    --danger: #ff6a5c;
    --danger-hover: #ff8478;
    --danger-tint: rgb(255 106 92 / 0.12);
    --on-danger: #2a0400;
    --ok: #6ccb5f;
    --ok-tint: rgb(108 203 95 / 0.14);
    --warn: #f4b446;
    --warn-tint: rgb(244 180 70 / 0.14);
    --neutral-tint: rgb(255 255 255 / 0.07);
    --m-drive: #46cff4;
    --m-disc: #9b8cff;
    --m-speed: #f4b446;
    --m-buffer: #4fd18b;
    --m-queue: #ff7aa8;
    --scroll-thumb: rgb(255 255 255 / 0.2);
    --scroll-thumb-hover: rgb(255 255 255 / 0.34);
    --shadow-flyout: 0 8px 28px rgb(0 0 0 / 0.5), 0 0 0 1px var(--stroke-strong);
    --chev: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12' fill='none' stroke='%23a9adbb' stroke-width='1.5' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='M2.75 4.5 6 7.75 9.25 4.5'/%3E%3C/svg%3E");
  }
}
```

Global rules:

- `html, body { height: 100%; margin: 0; background: var(--window-bg); color: var(--ink); font: 400 var(--t-body)/18px var(--font); }`
- `* { box-sizing: border-box; }` Numbers everywhere that change live (vitals, queue stats, pills, spec values):
  `font-variant-numeric: tabular-nums`.
- No `backdrop-filter` (the window is opaque; the "Mica" feel comes from flat `--window-bg` + translucent layers).
- Scrollbars: `scrollbar-width: thin; scrollbar-color: var(--scroll-thumb) transparent;`
- Text selection: `::selection { background: var(--accent-tint); }`
- The old orange accent and `--bg/--panel/--line/--muted/--good/--bad` variables are removed.

### 2.1 Icons

One hidden SVG sprite at the top of `<body>`: `<svg class="sprite" aria-hidden="true" style="display:none">` holding
`<symbol id="i-NAME" viewBox="0 0 16 16">…</symbol>` entries. Use: `<svg class="ic" aria-hidden="true"><use href="#i-NAME"/></svg>`.

```css
.ic { width: 16px; height: 16px; flex: none; fill: none; stroke: currentColor; stroke-width: 1.5;
      stroke-linecap: round; stroke-linejoin: round; }
.ic.lg { width: 20px; height: 20px; }   /* same symbols, scaled */
```

Symbol contents (all stroke-only; a `d="…h.01"` segment is a round dot):

| id | content |
|---|---|
| `i-disc` | `<circle cx="8" cy="8" r="6.25"/><circle cx="8" cy="8" r="1.75"/>` |
| `i-drive` | `<rect x="1.75" y="4.75" width="12.5" height="6.5" rx="1.5"/><path d="M4 8.75h4M11.75 8.75h.01"/>` |
| `i-refresh` | `<path d="M13.25 8a5.25 5.25 0 1 1-1.54-3.71M13.25 2.5v3h-3"/>` |
| `i-open` | `<path d="M1.75 12.25v-8.5h4l1.5 1.5h5v2M1.75 12.25l1.75-5h11l-1.75 5z"/>` |
| `i-save` | `<path d="M2.75 2.75h8.5l2 2v8.5H2.75zM5 2.75v3.5h5v-3.5M5 13.25v-4h6v4"/>` |
| `i-info` | `<circle cx="8" cy="8" r="6.25"/><path d="M8 7.25v4M8 4.75h.01"/>` |
| `i-eject` | `<path d="M8 3.25l4.75 5.5h-9.5zM3.25 12.25h9.5"/>` |
| `i-load` | `<path d="M8 12.75l4.75-5.5h-9.5zM3.25 3.75h9.5"/>` |
| `i-plus` | `<path d="M8 3.25v9.5M3.25 8h9.5"/>` |
| `i-folder-plus` | `<path d="M1.75 12.25v-8.5h4l1.5 1.5h7v7zM8 7.5v3M6.5 9h3"/>` |
| `i-trash` | `<path d="M2.75 4.25h10.5M6.25 4.25v-1.5h3.5v1.5M4.25 4.25l.5 9h6.5l.5-9M6.75 7v3.5M9.25 7v3.5"/>` |
| `i-up` | `<path d="M8 12.75v-9.5M4 7.25l4-4 4 4"/>` |
| `i-down` | `<path d="M8 3.25v9.5M4 8.75l4 4 4-4"/>` |
| `i-x` | `<path d="M3.75 3.75l8.5 8.5M12.25 3.75l-8.5 8.5"/>` |
| `i-check` | `<path d="M3.25 8.5l3 3 6.5-7"/>` |
| `i-chevron` | `<path d="M3.75 6l4.25 4.25L12.25 6"/>` |
| `i-bulb` | `<path d="M5.75 10.5a4.25 4.25 0 1 1 4.5 0v1.25h-4.5zM6.5 14h3"/>` |
| `i-gauge` | `<path d="M2.25 11.5a6.25 6.25 0 1 1 11.5 0M8 9.5l2.75-3.5"/>` |
| `i-layers` | `<path d="M8 2.25l6 3-6 3-6-3zM2 8l6 3 6-3M2 10.75l6 3 6-3"/>` |
| `i-list` | `<path d="M5.5 4h8M5.5 8h8M5.5 12h8M2.5 4h.01M2.5 8h.01M2.5 12h.01"/>` |
| `i-warn` | `<path d="M8 2.25l6.25 11h-12.5zM8 6.5v3.25M8 11.75h.01"/>` |
| `i-burn` | `<path d="M8 14.25c-2.6 0-4.5-1.8-4.5-4.4 0-2 1.2-3.2 2.3-4.5.9-1.1 1.5-2.2 1.4-3.6 2.6 1.2 5.3 4 5.3 7.9 0 2.7-1.9 4.6-4.5 4.6z"/>` |
| `i-panel` | `<rect x="1.75" y="2.75" width="12.5" height="10.5" rx="1.5"/><path d="M10.25 2.75v10.5"/>` |
| `i-term` | `<rect x="1.75" y="2.75" width="12.5" height="10.5" rx="1.5"/><path d="M4.5 6.25l2 1.75-2 1.75M8.5 10h3"/>` |
| `i-clock` | `<circle cx="8" cy="8" r="6.25"/><path d="M8 4.5V8l2.25 1.5"/>` |
| `i-tag` | `<path d="M2.25 2.25h5.5l6 6-5.5 5.5-6-6zM5.25 5.25h.01"/>` |
| `i-plug` | `<path d="M5.75 1.75v3M10.25 1.75v3M3.75 4.75h8.5v2.5a4.25 4.25 0 0 1-8.5 0zM8 11.5v2.75"/>` |
| `i-file` | `<path d="M3.75 1.75h5.5l3 3v9.5h-8.5zM9.25 1.75v3h3"/>` |
| `i-arrow-right` | `<path d="M3.25 8h9.5M8.75 4l4 4-4 4"/>` |

The app mark (top bar, 20px) is CSS only, no SVG: a 20px circle,
`background: radial-gradient(circle, var(--window-bg) 0 17%, var(--on-accent) 18% 30%, var(--accent) 31% 100%)`.
Keep the class `.disc` on it.

`app.js` gets a helper (section 6.2): `icon(name)` returns the `<svg class="ic"><use/></svg>` element.

---

## 3. Window layout

### 3.1 Wireframe at 1280×820

```
┌──────────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│ ◉ BurnO              ┌ ⛁ Real drives ▾ │ dvd+r:C:\tmp\disc.img; image.iso ┐        ⟳   ⌂ Open   ▣ Save       │ 48  top bar
│                      └────────────────── source field, max 480 ──────────┘                                   │
├──────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
│  Data   Audio CD   Image   Copy   Read / Rip   Scan   Erase   Tools                                      ◫   │ 40  tab strip
│  ▔▔                                                                                                          │     (16×3 indicator)
├──────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
│┌ • Drive ──────────┬ • Disc ───────────┬ • Speed ──────────┬ • Buffer ─────────┬ • Queue ──────────────────┐ │
││ E:                │ 25.03 GB free     │ 5.9 x      ╱╲_╱╲  │ 98 %      ▁▂▇▇▇▇  │ 1 active                  │ │ 92  vitals
││ HL-DT-ST BH16NS40 │ BD-R SRM · empty  │ Writing · 42.0%   │ Drive 96%         │ 1 running · 0 queued      │ │
││                   │ ▓▓░░░░░░░░░░░░░░  │                   │                   │                           │ │
│└───────────────────┴───────────────────┴───────────────────┴───────────────────┴───────────────────────────┘ │
│┌ DRIVES ──────────┐ ┌ content card ─────────────────────────────────────────┐ ┌ details pane ──────────────┐ │
││▌☑ ⛁ E:           │ │ Data project                          3 items  Clear  │ │ ◉  Disc in E:              │ │
││    HL-DT BH16NS40│ │ ┌ - - - - - - - drop zone - - - - - - - - - - - - - ┐ │ │ ┌ 💡 Tips               ⌃ ┐ │ │
││    [BD-R SRM]    │ │ ¦ photos              C:\Users\p\Pictures     ✕     ¦ │ │ │ • Drop files or …       │ │ │
││ ☐ ⛁ F:           │ │ ¦ report.pdf          C:\Users\p\Documents    ✕     ¦ │ │ │ • Tick several drives … │ │ │
││    ASUS DRW-24   │ │ ¦ notes.txt           C:\Users\p\Desktop      ✕     ¦ │ │ └─────────────────────────┘ │ │
││    [No disc]     │ │ ¦        Drop files and folders here                ¦ │ │ ▣ Medium                    │ │ main
││                  │ │ └ - - - - - - - - - - - - - - - - - - - - - - - - - ┘ │ │   BD-R SRM                  │ │ (1fr)
││                  │ │ [+ Add files] [+ Add folder]                          │ │   0041h · BD-R, 1 layer(s)  │ │
││                  │ │ Volume label [________]  File system [ISO+Joliet ▾]   │ │ ▣ Status                    │ │
││                  │ │ Video disc [No ▾]  ☐ Leave disc open  ☐ Keep folder … │ │   empty                     │ │
││                  │ │ ▸ Bootable disc                                       │ │   1 session (last: empty)   │ │
││                  │ └───────────────────────────────────────────────────────┘ │ ▣ Space                     │ │
││ ┌──────┬───────┐ │ ┌ burn panel (#burn-settings) ──────────────────────────┐ │   25.03 GB free             │ │
││ │ⓘ Disc│ⓘ Drive│ │ │ Write speed [Maximum ▾] ☑ Verify ☐ Simulate ☐ TAO     │ │   12219392 blocks           │ │
││ │⏏ Ejct│⤓ Close│ │ │ ▸ Advanced                         To: E: (BD-R SRM)  │ │ ▣ Write speeds   6x 4x 2x   │ │
││ └──────┴───────┘ │ │ ┌ >_ burno burn-data --label … E: ────────┐ [🔥 Burn] │ │ ▸ Raw report                │ │
│└──────────────────┘ └───────────────────────────────────────────────────────┘ └────────────────────────────┘ │
│┌ Queue  1 ─────────────────────── Clear finished ┐┌ Log ──────────────────────────────── Clear log ┐  ⌄      │
││ #3 Burn data   [Running] ▓▓▓▓▓░░░░ Writing 42.0% 5.9x  ✕ ││ #3 burno burn-data --label BACKUP …      │         │ 168 dock
││ #2 Quality scan [Done]   ▓▓▓▓▓▓▓▓▓                     ✕ ││ #3 warning: …                            │         │
│└─────────────────────────────────────────────────┘└─────────────────────────────────────────────────┘         │
├──────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
│ (BurnO 0.9.0) (2 drives) (1 ticked for burning) (⚠ Simulated drives)                  (● Burning #3 · 42%)   │ 28  status bar
└──────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

(Glyphs in the wireframe are placeholders; real icons are the sprite symbols of 2.1.)

### 3.2 Grid

DOM order (also the tab order): `header.topbar` → `nav#tabs` → `section.vitals` → `main` (`aside.rail`,
`section.work`, `aside.details`) → `footer.dock` → `div.statusbar`. The sprite `<svg>` comes first, `<script src="app.js">` last.

```css
body { display: grid; height: 100vh; overflow: hidden;
  grid-template-rows: var(--topbar-h) var(--tabs-h) auto minmax(0, 1fr) auto var(--status-h); }
.vitals { height: var(--vitals-h); margin: 0 var(--edge) var(--gap); display: grid;
  grid-template-columns: repeat(5, minmax(0, 1fr)); }
main { display: grid; min-height: 0; padding: 0 var(--edge); gap: var(--gap);
  grid-template-columns: var(--rail-w) minmax(0, 1fr) var(--details-w); }
.work { display: grid; min-height: 0; gap: var(--gap); grid-template-rows: minmax(0, 1fr) auto; } /* content card, burn panel */
.dock { height: var(--dock-h); margin: var(--gap) var(--edge); display: grid; gap: var(--gap);
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); min-height: 0; }
```

- `aside.rail`, `.content` (the content card), `aside.details`, the two dock panes: each is a **card**
  (`background: var(--layer); border: 1px solid var(--stroke); border-radius: var(--r-lg);`) with its own
  `overflow: auto`. The vitals strip is one card split by 1px `--stroke` vertical dividers (like the reference).
- When `#burn-settings` is `.hidden` (non-burn tabs) the content card takes the whole centre column.
- `body.dock-collapsed .dock { height: 32px; }` — only the pane heads show (see 4.13).

### 3.3 Responsive rules

Width:

| Window width | Change |
|---|---|
| ≥ 1280 | `--details-w: 348px`. |
| 1120–1279 (default 1120) | as tokens: rail 248, details 320 (centre ≈ 512px at 1120). |
| 1000–1119 | `--rail-w: 216px; --details-w: 288px`. Open/Save buttons become icon-only. |
| 820–999 | `--rail-w: 216px`. **Details pane leaves the grid** (`main` → 2 columns) and becomes a right-side flyout: `position: fixed; top: calc(var(--topbar-h) + var(--tabs-h)); right: var(--edge); bottom: calc(var(--status-h) + var(--gap)); width: 320px; background: var(--layer-solid); box-shadow: var(--shadow-flyout); z-index: 20`, hidden unless `body[data-details="open"]`. It opens automatically when the user presses **Disc info** / **Drive info** or clicks a drive, and via the `#details-toggle` button; closes with the toggle, Esc, or its own close button (`#details-close`, shown only in flyout mode). Vitals: hide `.v-spark`; figure drops to 26px. Source field max-width 320px. Queue rows switch to two lines (4.13). Quick actions in the rail stay a 2×2 grid. |

At ≥ 1000 the same toggle collapses the pane in place: `body[data-details="closed"] main` → 2 columns, pane `display: none`.
Default (no attribute): open at ≥ 1000, closed below.

Height:

| Window height | Change |
|---|---|
| ≥ 720 | as tokens. |
| 640–719 | `--vitals-h: 64px` (compact vitals: label + figure on one line at 20px, `.v-sub` and `.v-spark` hidden, disc bar stays as a 3px line on the card's bottom edge); `--dock-h: 136px`. |
| 560–639 | also `--dock-h: 112px`; `.work` stops pinning the burn panel: `.work { display: block; overflow: auto; }`, the content card and panel get `overflow: visible` and scroll together as one column. |

Minimum 820×560 result: top 48 + tabs 40 + vitals 64 + dock 112 + status 28 + gaps ≈ 316 → ≈ 244px of scrolling work area;
collapsing the dock gives 80px more.

---

## 4. Component specs

Shared interaction states (apply unless a component says otherwise):

- **hover**: background `--hover` (subtle surfaces) or `--control-hover` (controls); `transition: background var(--t-fast)`.
- **active/pressed**: background `--press`, text `--ink-2`.
- **disabled**: `opacity: .45; cursor: default; pointer-events: none` (for `<button disabled>`, inputs).
- **focus-visible**: `outline: 2px solid var(--accent); outline-offset: 2px; border-radius` as the element (inputs: offset 0 — see 4.6).
- Cursor stays `default` on buttons and tabs (desktop convention); `pointer` is not used.

### 4.1 Top bar — `header.topbar`

```html
<header class="topbar">
  <div class="brand"><span class="disc"></span>BurnO</div>
  <div class="source-field" role="group" aria-label="Drive source">
    <svg class="ic"><use href="#i-drive"/></svg>
    <select id="source" aria-label="Drive source">…3 options unchanged…</select>
    <input id="virt-specs" class="hidden" aria-label="Virtual drives" placeholder="dvd+r:C:\tmp\disc.img; image.iso">
  </div>
  <div class="top-actions">
    <button id="refresh" class="btn icon" title="Refresh drives" aria-label="Refresh drives"><svg class="ic"><use href="#i-refresh"/></svg></button>
    <button id="open-project" class="btn subtle" title="Open project"><svg class="ic"><use href="#i-open"/></svg><span>Open</span></button>
    <button id="save-project" class="btn subtle" title="Save project"><svg class="ic"><use href="#i-save"/></svg><span>Save</span></button>
  </div>
</header>
```

- Grid `1fr minmax(240px, 480px) 1fr`, height 48, padding `0 var(--edge)`, no bottom border (the bar sits on the window background).
- `.brand`: `font: 600 14px/20px var(--font-display)`; mark 20px; gap 10px.
- `.source-field`: height 32, `background: var(--control); border: 1px solid var(--stroke-strong); border-radius: var(--r-md)`,
  padding `0 8px`, gap 8, icon `--ink-2`. The `select` and `input` inside are borderless/transparent, height 30.
  `#source` width `auto` (content) when `#virt-specs` is visible, else `flex: 1`. `#virt-specs` gets `flex: 1`, a 1px `--stroke`
  left divider, `font-family: var(--font-mono); font-size: 12px`, drop the `size` attribute.
  Focus: `:focus-within` → border `--accent` + bottom 2px accent line (inset box-shadow `0 -1px 0 var(--accent) inset`); the inner controls have no own outline.
- `.top-actions`: right aligned, gap 4. At < 1120px hide the `<span>` labels of Open/Save (buttons become 32×32 icon buttons; `title` and add `aria-label`).
- Error from source switching is unchanged (appears in the rail, 4.4).

### 4.2 Tab strip — `nav#tabs`

```html
<nav id="tabs" role="tablist" aria-label="Tasks">
  <button data-tab="data" class="on" role="tab" aria-selected="true" aria-controls="tab-data">Data</button>
  … audio "Audio CD", image "Image", copy "Copy", read "Read / Rip", scan "Scan", erase "Erase", tools "Tools" …
  <span class="grow"></span>
  <button id="details-toggle" class="btn icon" title="Show or hide details" aria-label="Details pane" aria-pressed="true"><svg class="ic"><use href="#i-panel"/></svg></button>
</nav>
```

- Height 40, padding `0 var(--edge)`, gap 4, `display: flex; align-items: stretch; overflow-x: auto; scrollbar-width: none` (never wraps).
- Tab button: no border/background, padding `0 12px`, `font: 400 14px/20px var(--font)`, colour `--ink-2`, `position: relative`, `white-space: nowrap`, radius `--r-sm`.
  - hover: colour `--ink`, background `--hover`.
  - `.on`: colour `--ink`, weight 600; indicator `::after { content:""; position:absolute; left:50%; bottom:4px; width:16px; height:3px; margin-left:-8px; border-radius:2px; background:var(--accent); }`.
    To avoid width jump between 400/600, reserve bold width: `button::before { content: attr(data-label); font-weight:600; visibility:hidden; height:0; display:block; }` with `data-label` equal to the text (or simply keep weight 600 on all and use colour only — implementer's choice; no layout shift is the requirement).
  - Indicator entrance: `transform: scaleX(0→1)` over `--t-med` `--ease-out`.
- `#tabs button` selector in app.js would also match `#details-toggle`; so wire tabs with `#tabs button[data-tab]` (section 6.2).
- Keyboard: Left/Right move focus between tabs, Home/End jump, Enter/Space activate (section 7).

### 4.3 Vitals strip — `section.vitals`

```html
<section class="vitals" aria-label="Status">
  <div class="vital" id="v-drive"  style="--c: var(--m-drive)">
    <div class="v-head"><span class="v-dot"></span><span class="v-label">Drive</span><span class="v-cap"></span></div>
    <div class="v-main"><span class="v-fig">—</span><span class="v-unit"></span></div>
    <div class="v-sub"></div>
    <svg class="v-spark" viewBox="0 0 120 36" preserveAspectRatio="none" aria-hidden="true"><polyline/></svg>   <!-- speed, buffer only -->
    <div class="v-bar"><div></div></div>                                                                  <!-- disc only -->
  </div>
  … #v-disc (--m-disc), #v-speed (--m-speed), #v-buffer (--m-buffer), #v-queue (--m-queue)
</section>
```

- Card: `position: relative; padding: 10px 14px 10px; border-left: 1px solid var(--stroke)` (none on the first); the strip is the card.
- `.v-head`: 12px, `--ink-2`; `.v-dot` 6px circle `background: var(--c)`; `.v-cap` right-aligned caption (the scale max, e.g. `16x`, `100%`, `25.0 GB`), `--ink-3`.
- `.v-fig`: `font: 300 var(--t-figure)/38px var(--font-display)`; `.v-unit`: 14px `--ink-2`, baseline-aligned, margin-left 6px.
  When the figure text is longer than 5 characters add class `.long` → `font: 400 var(--t-metric)/38px` with ellipsis.
- `.v-sub`: 12px `--ink-2`, single line, ellipsis.
- `.v-spark`: absolute, right 12px, bottom 12px, width 42% of the card, height 36px; `polyline { fill:none; stroke: var(--c); stroke-width:1.5; vector-effect: non-scaling-stroke; }`. Idle: a flat line at the bottom in `--stroke-strong`.
- `.v-bar` (disc): absolute, left 14, right 14, bottom 10, height 4, radius 2, track `--neutral-tint`, fill `var(--c)`; fill width animates `--t-slow`.
- No hover state (not interactive). Whole strip `aria-live="off"`; each card gets a readable `title` with the same text.

Data sources (all existing data; one new function `renderVitals()` in app.js — section 6.2):

| Card | Figure / unit | Sub line | Extra | Source | Idle / empty |
|---|---|---|---|---|---|
| **Drive** | active drive's `name` (class `long` if > 5 chars) | `vendor product` | `.v-cap`: `rev REVISION`; if more than one drive is ticked: sub becomes `vendor product · N ticked` | `state.drives` row whose `index == state.current` | no drives: fig `—`, sub `No optical drives`; row has `error`: sub = the error text in `--danger` |
| **Disc** | free space number + unit `GB free` | `MEDIUM · STATUS` (medium without the `(0041h)` code) | bar = used / (used + free); `.v-cap` = total `NN.NN GB` | parsed `quick media` report of the active drive (`state.media`, see 6.2): lines `Medium`, `Status`, `Used  N blocks (X GB)`, `Free  N blocks (X GB)` | report not loaded: fig `—`, sub = row `medium`; no `Free` line: fig `0` unit `GB free`, bar 100% if `Used` exists else 0; quick failed: fig `—`, sub `No disc info` |
| **Speed** | current speed, 1 decimal + unit `x` | `STAGE · PCT%` | sparkline of the last 60 `speed` samples; `.v-cap` = first value of the `Speeds` line (the maximum) | `progress` events of the **running** task: `type: speed → x`, `stage → stage`, `percent → pct`. With several drives in one task: use the entry whose `drive` equals the active drive's name or index, else the mean of entries with `x > 0`, and append ` · N drives` to the sub | no running task: fig `—`, sub `Idle`; cap still shows the disc's max speed if known; sparkline flat |
| **Buffer** | host buffer % + unit `%` | `Drive NN%` when `device != null`, else `Host buffer` | sparkline of the last 60 `host` values, y-range 0–100; figure turns `--warn` below 50, `--danger` below 20 | `progress` events `type: buffer → host, device` of the running task (same drive rule as Speed) | fig `—`, sub `No job running` |
| **Queue** | count of tasks in `queued` + `running` + unit `active` | `R running · Q queued` and, if any, ` · F failed` (the failed part in `--danger`) | `.v-cap`: `D done` | `state.tasks` values' `task.state` | fig `0`, sub `Nothing queued` (or `D finished` if any remain listed) |

Sample buffers (`state.spark = { speed: [], buffer: [] }`) are cleared when a task leaves `running`. Polyline points: x = i·(120/59), y = 34 − v/max·32 (max = max sample, min 1, for speed; 100 for buffer).

### 4.4 Drive rail — `aside.rail`

```html
<aside class="rail">
  <h3 class="rail-title">Drives <span class="count" id="drive-count"></span></h3>
  <div id="drives" class="list drives" role="listbox" aria-label="Drives"></div>
  <div class="quick" role="group" aria-label="Drive actions">
    <button data-quick="media" class="btn"><svg class="ic"><use href="#i-disc"/></svg>Disc info</button>
    <button data-quick="info"  class="btn"><svg class="ic"><use href="#i-info"/></svg>Drive info</button>
    <button data-quick="eject" class="btn"><svg class="ic"><use href="#i-eject"/></svg>Eject</button>
    <button data-quick="load"  class="btn"><svg class="ic"><use href="#i-load"/></svg>Close tray</button>
  </div>
</aside>
```

- Rail: flex column, padding 8; `#drives` is `flex: 1; overflow: auto` with **no border/background of its own** (override `.list`); `.quick` is pinned at the bottom, `display: grid; grid-template-columns: 1fr 1fr; gap: 4px`, top hairline + 8px padding. Quick buttons: `justify-content: flex-start`, height 32, 12px text.
- `.rail-title`: `font: 600 12px/16px`, `--ink-2`, no uppercase, padding `4px 8px 8px`; `.count` is a neutral pill (4.14 style, 18px high).

Drive card, built by `renderDrives` (new structure; keeps `.item`, the checkbox, `.name`, `.sub`, `.err`):

```html
<div class="item drive current" role="option" aria-selected="true" tabindex="0">
  <input type="checkbox" title="Burn on this drive (tick several to burn copies in parallel)" aria-label="Burn on E:">
  <span class="d-tile"><svg class="ic lg"><use href="#i-drive"/></svg></span>
  <div class="d-body">
    <span class="name">E:</span>
    <span class="d-model">HL-DT-ST BH16NS40</span>
    <div class="sub"><span class="chip">BD-R SRM</span></div>
  </div>
</div>
```

- Card: `display: grid; grid-template-columns: auto 32px minmax(0,1fr); gap: 8px; align-items: start; padding: 8px; border-radius: var(--r-md); border: 1px solid transparent; position: relative; margin-bottom: 2px`. No row dividers.
- `.d-tile`: 32×32, radius 6, `background: color-mix(in srgb, var(--m-drive) 14%, transparent); color: var(--m-drive)`, icon centred.
- `.name`: 13px/600, ellipsis. `.d-model`: 12px `--ink-2`, ellipsis (`vendor product`, trimmed). `.sub`: margin-top 4px.
- `.chip` (medium): pill, height 18, padding `0 8px`, 12px, `background: var(--neutral-tint); color: var(--ink-2)`. Text = `r.medium` as given (the "Disc: " prefix is dropped).
- States:
  - hover: background `--hover`.
  - `.current` (active drive): background `--layer-strong`, border `--stroke`, and a vertical accent indicator
    `::before { left: 0; top: 50%; width: 3px; height: 16px; margin-top: -8px; border-radius: 2px; background: var(--accent); }`. (Replaces the inline `fontWeight`.)
  - checked checkbox, not current: no extra decoration (the check is the signal).
  - `.err`: tile uses `--danger` tint/colour with `i-warn`; `.sub` shows the error as plain text in `--danger`, wrapping (max 3 lines), no chip.
  - focus-visible on the card: standard ring. Enter/Space on the card = click (select + load disc info). The checkbox is its own tab stop.
- Message item (source errors, "Add virtual drives: …"): `<div class="item rail-msg err">text</div>` — `--danger` text on `--danger-tint`, radius 6, padding 8, 12px, wraps.
- Empty item ("No optical drives found"): `<div class="item rail-msg">` — centred, `--ink-2`, with `i-drive` (20px) above the text, padding `24px 8px`.

### 4.5 Content card — `.content` inside `section.work`

```html
<section class="work">
  <div class="content">
    <div class="tab on" id="tab-data" role="tabpanel" aria-labelledby="…">…</div>
    … the other 7 .tab panels …
  </div>
  <div id="burn-settings" class="panel action">…</div>
</section>
```

- `.content`: card, `overflow: auto; padding: 16px`.
- `.tab { display: none; } .tab.on { display: flex; flex-direction: column; gap: 12px; min-height: 100%; }`
- Tab header (first child of each panel): `<div class="tab-head"><h2>Data project</h2><span class="grow"></span>…right-side controls…</div>` —
  `h2`: `font: 600 var(--t-subtitle)/20px`, margin 0. Titles: *Data project, Audio CD, Burn an image, Copy a disc, Read and rip, Quality scan, Erase or format, Tools*.
- Section title inside a tab (`h4`): `font: 600 13px/18px`, margin 0.
- `.section` (used on Read / Rip and Tools; a Fluent "settings card"):
  ```html
  <div class="section">
    <span class="tile"><svg class="ic lg"><use href="#i-…"/></svg></span>
    <div class="s-text"><h4>Title</h4><p class="s-desc">One-line description</p></div>
    <div class="s-body">…fields (.grid) and buttons (.row)…</div>
  </div>
  ```
  `display: grid; grid-template-columns: 36px minmax(0,1fr); column-gap: 12px; row-gap: 8px; padding: 12px; background: var(--layer); border: 1px solid var(--stroke); border-radius: var(--r-md)`; `.s-body` spans column 2. `.tile`: 36×36, radius 8, tinted like 4.11. `.s-desc`: 12px `--ink-2`, margin 0.
- Layout helpers kept: `.row` (flex, gap 8, wrap, align centre, margin 0), `.grid` (`grid-template-columns: repeat(auto-fill, minmax(200px, 1fr)); gap: 10px 16px; align-items: end`), `.grow`, `.hidden`.

### 4.6 Form fields

Label pattern is unchanged: `<label>Caption <input|select></label>` stacked (`display:flex; flex-direction:column; gap:4px`), caption 12px `--ink-2`.

- **Text / number input**: height 32, padding `0 10px`, `font: inherit; color: var(--ink); background: var(--control); border: 1px solid var(--stroke-strong); border-bottom-color: var(--stroke-control-bottom); border-radius: var(--r-sm)`; `min-width: 0; width: 100%`.
  - hover: background `--control-hover`. focus: background `--layer-solid`, `border-bottom: 2px solid var(--accent)` (reduce bottom padding by 1px to avoid a jump), `outline: none`. Under `forced-colors` restore the outline.
  - placeholder: `--ink-3`. disabled: shared rule.
  - invalid (`:invalid` on number inputs out of range, and `maxlength` is native): `border-bottom-color: var(--danger)`.
  - Path-like inputs (`#read-out, #dump-out, #rip-dir, #verify-image, #conv-in, #conv-out, #copy-keep, #data-boot, #data-efi`): `font-family: var(--font-mono); font-size: 12px`.
  - Remove the `size=` attributes on `#verify-image, #conv-in, #conv-out`; they flex (`flex: 1 1 180px`).
- **Select**: same box as input plus `appearance: none; padding-right: 28px; background-image: var(--chev); background-repeat: no-repeat; background-position: right 8px center`. No bottom accent stroke at rest (uniform `--stroke-strong` border); focus-visible: standard outline ring, offset 1px. The native popup follows `color-scheme`.
- **Checkbox** (Fluent check, not a toggle — there are many per panel): `label.check` = `display: inline-flex; align-items: center; gap: 8px; min-height: 32px; color: var(--ink)`.
  `input[type=checkbox] { appearance: none; width: 18px; height: 18px; margin: 0; flex: none; border: 1px solid var(--stroke-control-bottom); border-radius: var(--r-sm); background: var(--control); display: grid; place-content: center; }`
  - checked: `background: var(--accent); border-color: var(--accent);` and a check mark drawn with
    `::after { content:""; width: 10px; height: 6px; border: solid var(--on-accent); border-width: 0 0 1.5px 1.5px; transform: translateY(-1px) rotate(-45deg); }`
  - hover: background `--control-hover` (unchecked) / `--accent-hover` (checked). pressed: `--accent-press`. disabled: shared. focus-visible: standard ring.
  - Same style for the drive-card checkbox.
- **details / summary** (`Bootable disc`, `Advanced`, `Raw report`, Tips): `summary { list-style: none; display: inline-flex; align-items: center; gap: 6px; height: 28px; padding: 0 8px 0 4px; margin-left: -4px; border-radius: var(--r-sm); color: var(--ink-2); font-size: 13px; }`, hide `::-webkit-details-marker`; a 12px chevron drawn by `summary::before` (`background: currentColor; mask: var(--chev) center/12px no-repeat; width:12px; height:12px; transform: rotate(-90deg)`), rotating to 0° on `[open]` over `--t-med`. hover: `--hover` + `--ink`. Content below gets `padding-top: 8px`.
- **Inline hint / muted text** (`.muted`, `.hint`, `.s-desc`): `color: var(--ink-2)` (no opacity).

### 4.7 Buttons

All: `display: inline-flex; align-items: center; justify-content: center; gap: 6px; height: 32px; padding: 0 12px; font: 400 13px/18px var(--font); border-radius: var(--r-sm); white-space: nowrap; user-select: none; transition: background var(--t-fast), border-color var(--t-fast)`.

| Variant | Class | Rest | Hover | Pressed |
|---|---|---|---|---|
| Default | `button` / `.btn` | bg `--control`, border `1px solid --stroke-strong`, text `--ink` | bg `--control-hover` | bg `--press`, text `--ink-2` |
| Accent | `.primary` | bg `--accent`, border `--accent`, text `--on-accent`, weight 600 | bg/border `--accent-hover` | `--accent-press` |
| Subtle | `.subtle` | transparent, no border, text `--ink` | bg `--hover-strong` | bg `--press` |
| Icon | `.icon` (with `.btn`/`.subtle`) | 32×32, padding 0, transparent, no border, icon `--ink-2` | bg `--hover-strong`, icon `--ink` | bg `--press` |
| Danger | `.danger` | bg `--danger-tint`, border `1px solid color-mix(in srgb, var(--danger) 45%, transparent)`, text `--danger`, weight 600 | bg `--danger`, border `--danger`, text `--on-danger` | bg `--danger-hover` |
| Small | `.sm` | height 24, padding `0 8px`, 12px (dock heads, list rows) | | |

- Disabled: shared rule (and accent keeps its colours at 45% opacity).
- Focus-visible: standard ring on all variants.
- `aria-pressed="true"` on `.icon` toggle (`#details-toggle`, `#dock-toggle`): bg `--hover-strong`, icon `--accent-text`.
- Primary action buttons carry an icon before the label: `#burn-go` `i-burn`, `#copy-go` `i-disc`, `#read-go`/`#dump-go`/`#rip-go` `i-down`, `#scan-go` `i-gauge`; `#erase-go`/`#format-go` `i-warn`. Labels unchanged.
- Browse buttons (`Choose…`, `…`): default variant; the two `…` buttons in Tools become icon buttons with `i-open` and `aria-label="Choose input"` / `"Choose output"` (keep ids).

### 4.8 Drop zones

```html
<div class="drop" data-drop="data">
  <div id="data-list" class="list files"></div>
  <p class="hint"><svg class="ic lg"><use href="#i-folder-plus"/></svg><span>Drop files and folders here</span></p>
</div>
```

- `.drop`: `flex: 1 1 auto; min-height: 112px; display: flex; flex-direction: column; border: 1px dashed var(--stroke-strong); border-radius: var(--r-lg); background: var(--layer); padding: 4px; transition: background var(--t-med), border-color var(--t-med)`.
- **Empty** (`.drop:not(.has-items)`): the hint is centred both ways, icon 20px above the text, `--ink-2`.
- **With items** (`.drop.has-items`, class toggled by `renderList` / `setImage`): the list fills, hint shrinks to one 12px line at the bottom (`padding: 6px`), icon hidden.
- **`.over`** (drag in progress; class set by the existing Tauri drag events): `border: 1px solid var(--accent); background: var(--accent-tint);` hint text `--accent-text`.
- `.drop .files`: `flex: 1; overflow: auto; max-height: none; border: 0; background: transparent`.
- Image tab: `#image-path.path` is shown as a single file row inside the zone — `i-file` tile (32px, `--m-disc` tint) + path in mono 12px, `word-break: break-all`; when it reads "No image chosen" (no `has-items`) it is hidden and only the hint shows.

### 4.9 File lists — `.list.files`, rows built by `renderList`

```html
<div class="item">
  <span class="no">01</span>                      <!-- audio only -->
  <span class="name" title="C:\…\track.flac"><span class="f-base">track.flac</span><span class="f-dir">C:\Music\Album</span></span>
  <button class="btn icon sm" title="Move up" aria-label="Move up">…i-up…</button>      <!-- audio only -->
  <button class="btn icon sm" title="Move down" aria-label="Move down">…i-down…</button> <!-- audio only -->
  <button class="btn icon sm" title="Remove" aria-label="Remove">…i-x…</button>
</div>
```

- Row: height 32, `display: flex; align-items: center; gap: 8px; padding: 0 4px 0 10px; border-radius: var(--r-sm)`; no dividers; hover `--hover`.
- `.no`: mono 12px, `--ink-3`, width 20px. `.name`: flex 1, single line; `.f-base` `--ink`, `.f-dir` 12px `--ink-2` with 10px left margin; both ellipsize (`.f-base` `flex: 0 1 auto`, `.f-dir` `flex: 1 1 0`).
  Base name = text after the last `/` or `\` (whole path if none); dir = the rest.
- Row buttons: 24×24 icon buttons, `--ink-2`; hidden (`opacity: 0`) until row hover or focus-within, always visible for keyboard focus; disabled ↑/↓ at the ends stay at 30% opacity when shown. Remove hover: icon `--danger`.
- Count: `#data-count` / `#audio-count` (new spans in the tab head) show `N items` / `N tracks`, `--ink-2` 12px; empty when 0.
- Generic `.list` (base): no border; `:empty { display: none }` kept (except `#queue`, 4.13).

### 4.10 Burn (action) panel — `#burn-settings.panel.action`

```html
<div id="burn-settings" class="panel action">
  <div class="grid burn-opts">
    <label>Write speed <select id="burn-speed"><option value="">Maximum</option></select></label>
    <label class="check"><input type="checkbox" id="burn-verify" checked> Verify after burning</label>
    <label class="check"><input type="checkbox" id="burn-test"> Simulate (laser off)</label>
    <label class="check"><input type="checkbox" id="burn-tao"> Track-at-once / incremental</label>
  </div>
  <details class="advanced"><summary>Advanced</summary>
    <div class="grid">…#burn-no-opc, #burn-no-bufe, #burn-overburn, #burn-layer (unchanged)…</div>
  </details>
  <div class="action-row">
    <div class="cmd-box"><svg class="ic"><use href="#i-term"/></svg><p class="cmd" id="burn-cmd"></p></div>
    <span class="target" id="burn-target"></span>
    <button class="primary" id="burn-go"><svg class="ic"><use href="#i-burn"/></svg>Burn</button>
  </div>
</div>
```

- Panel: `background: var(--layer-strong); border: 1px solid var(--stroke); border-radius: var(--r-lg); padding: 10px 12px; display: flex; flex-direction: column; gap: 6px`.
- `.burn-opts`: `display: flex; flex-wrap: wrap; gap: 4px 16px; align-items: end`; the speed label is `flex: 0 0 150px`.
- `.action-row`: `display: flex; align-items: center; gap: 10px`.
  - `.cmd-box`: `flex: 1; min-width: 0; display: flex; gap: 8px; align-items: flex-start; padding: 6px 10px; background: var(--neutral-tint); border-radius: var(--r-sm); max-height: 52px; overflow: auto` (2 lines, scrolls). `.cmd`: `margin: 0; font: 12px/20px var(--font-mono); color: var(--ink-2); word-break: break-all; user-select: text`.
  - `.cmd.err` (preview refused): text `--danger`; the box gets `--danger-tint` (`.cmd-box:has(.cmd.err)`, or toggle a class on the box in `updatePreview`) and the icon becomes `i-warn` coloured `--danger`.
  - `#burn-target` (new, informational): 12px `--ink-2`, max-width 180px, ellipsis: `To E:` / `To E:, F: (2 drives)`; when no drive is ticked: `No drive ticked` in `--danger`.
  - `#burn-go`: height 36, min-width 112, 14px/600.
- Visible only on data/audio/image tabs (existing `.hidden` toggle).

### 4.11 Details pane — `aside.details`

```html
<aside class="details" aria-label="Details">
  <div class="d-head">
    <svg class="ic xl" id="report-icon"><use href="#i-disc"/></svg>
    <h2 id="report-title">Disc</h2>
    <button id="details-close" class="btn icon" aria-label="Close details" title="Close">…i-x…</button>
  </div>
  <details class="tips" id="tips" open>
    <summary><svg class="ic"><use href="#i-bulb"/></svg>Tips</summary>
    <ul data-tip="data">…</ul> <ul data-tip="audio">…</ul> … one <ul> per tab (text in section 5) …
  </details>
  <div id="report-rows" class="spec-rows"></div>
  <details class="raw" id="raw-report"><summary>Raw report</summary>
    <pre id="media" class="report"></pre>
  </details>
</aside>
```

- Pane: card, `padding: 16px; overflow: auto; display: flex; flex-direction: column; gap: 12px`.
- `.d-head`: flex, gap 12, align centre. `.ic.xl` 32px (stroke 1.5 → use `stroke-width: 1` at this size). `h2`: `font: 600 var(--t-title)/32px var(--font-display); margin: 0`, ellipsis. Title text: `Disc in E:` (after Disc info), `Drive E:` (after Drive info), `Disc` when nothing is loaded. `#details-close` shows only in flyout mode (< 1000px).
- **Tips box** `.tips`: `border: 1px solid var(--stroke); border-radius: var(--r-lg); padding: 4px 12px 10px; background: transparent`. Summary: full width, 13px `--ink`, bulb icon `--accent-text`, chevron on the right (`margin-left: auto`; override the generic left chevron). `ul`: `margin: 4px 0 0; padding: 0; list-style: none; display: none`; shown by `body[data-tab="NAME"] .tips ul[data-tip="NAME"] { display: grid; gap: 6px; }`. `li`: 12px/16px `--ink-2`, `padding-left: 14px`, with a 4px round `--ink-3` bullet (`::before`). The open/closed state persists in `localStorage["burno.tips"]`.
- **Spec rows** `#report-rows` (built by the new `renderReport`, 6.2):
  ```html
  <div class="spec">
    <span class="tile" style="--c: var(--m-disc)"><svg class="ic lg"><use href="#i-disc"/></svg></span>
    <div><div class="s-label">Medium</div><div class="s-value">BD-R SRM</div><div class="s-sub">0041h · BD-R, 1 layer(s)</div></div>
  </div>
  ```
  `.spec`: grid `36px minmax(0,1fr)`, gap 12, padding `6px 0`. `.tile`: 36×36, radius 8, `background: color-mix(in srgb, var(--c) 14%, transparent); color: var(--c)`. `.s-label` 12px `--ink-2`; `.s-value` 13px/600 `--ink`, wraps, `user-select: text`; `.s-sub` 12px `--ink-2`, wraps.

  Mapping from the report header lines (lines before the first blank line; a line is `KEY` + spaces + `VALUE`, matched by the known keys below, longest key first; unknown lines are ignored here and remain in the raw report):

  | Report | Row label | Value | Sub | Icon / colour |
  |---|---|---|---|---|
  | media | Medium | `Medium` without the trailing `(XXXXh)` | the `(XXXXh)` code · `Book type` value if present | `i-disc` / `--m-disc` |
  | media | Status | `Status` | `Sessions` value → `N session(s) (last: …)` as given | `i-clock` / `--m-buffer` |
  | media | Space | `Free` → `25.03 GB free` (the part in brackets); if no `Free` line: `No free space` | `Used X GB` if present · free block count `N blocks` | `i-layers` / `--m-disc`, plus a 4px bar (as `.v-bar`) under the sub |
  | media | Write speeds | `Speeds` value | — | `i-gauge` / `--m-speed` |
  | media | Media ID | `Media ID` | — (the `(M-DISC)` note is part of the value) | `i-tag` / `--m-queue` |
  | media | Layer break | `Layer 0` value | — | `i-layers` / `--m-drive` |
  | media | ATIP | `ATIP` value | — | `i-info` / `--m-drive` |
  | media | Tracks | `N track(s)` = number of lines after the `Tracks:` table header | `See raw report` | `i-list` / `--m-queue` |
  | info | Drive | `Drive` value (name and path) | — | `i-drive` / `--m-drive` |
  | info | Model | `Vendor` + ` ` + `Product` | `Revision R` · `Vendor data` if present | `i-tag` / `--m-drive` |
  | info | Interface | `Interface` | `Serial S` if present | `i-plug` / `--m-buffer` |
  | info | Medium | `Medium` | — | `i-disc` / `--m-disc` |
  | info | Ready | `Ready` (`yes` / `no (…)`) — value in `--danger` when it starts with `no` | — | `i-check` or `i-warn` / `--m-buffer` or `--danger` |
  | info | Capabilities | `P profiles · F features` (line counts of the two lists) | `See raw report` | `i-list` / `--m-queue` |

  Rows whose source line is missing are skipped. A `warning:` line in the report renders as an InfoBar (below) above the rows.
- **States**:
  - nothing loaded: `#report-rows` shows an empty state — `i-disc` 20px + "Pick a drive, then Disc info." in `--ink-2`, centred, padding 24.
  - `quick` threw (the `#media` text is the error): one InfoBar `.infobar.err` (`display:flex; gap:8px; padding:8px 10px; border-radius: var(--r-md); background: var(--danger-tint); color: var(--danger)`; `i-warn`) with the message; no rows.
  - eject / load: pane unchanged (as today).
- **Raw report**: `.raw` collapsed by default; `pre.report`: `font: 12px/18px var(--font-mono); white-space: pre; overflow-x: auto; margin: 0; padding: 8px 10px; background: var(--neutral-tint); border-radius: var(--r-sm); user-select: text`. If the header parse yields no rows for a non-error report, open `.raw` automatically so nothing is hidden.

### 4.12 Scan chart

- `#scan-chart` stays `<canvas width="900" height="300">`; CSS: `width: 100%; max-width: none; height: auto; aspect-ratio: 3 / 1; background: var(--layer); border: 1px solid var(--stroke); border-radius: var(--r-lg); margin: 0`.
- `drawScan` reads colours from tokens instead of literals: `const css = getComputedStyle(document.documentElement); const tok = (n) => css.getPropertyValue(n).trim();`
  - frame + 4 horizontal grid lines at the tick values: `--chart-grid` (1px); axis text: `--chart-ink`, `11px` + the `--font` family.
  - C2 bars: `--chart-c2`; unreadable bands: `--chart-bad` at `globalAlpha = 0.35` (so the speed line stays visible), then reset alpha.
  - speed line: `--chart-speed`, 1.5px, round joins.
- Sharpness: at draw time set `cv.width = 900 * dpr; cv.height = 300 * dpr; ctx.scale(dpr, dpr)` (`dpr = Math.min(window.devicePixelRatio || 1, 2)`) and keep all maths in 900×300 units.
- Keep the last scan's rows in `state.lastScan`; redraw on `matchMedia('(prefers-color-scheme: dark)')` `change`.
- Empty (no scan yet): canvas shows only the frame; `#scan-summary:empty` hidden. While scanning the summary reads "Scanning…" (existing).
- Legend `p.legend`: 12px `--ink-2`, flex with 16px gaps; `.sw` 10×10, radius 2: `.sw.speed { background: var(--chart-speed) } .sw.c2 { background: var(--chart-c2) } .sw.bad { background: var(--chart-bad) }`.
- `#scan-summary.report`: styled as the raw report block (4.11).

### 4.13 Dock: queue and log — `footer.dock`

```html
<footer class="dock">
  <section class="pane queue-pane" aria-label="Queue">
    <div class="pane-head"><svg class="ic"><use href="#i-list"/></svg><span class="p-title">Queue</span><span class="count" id="queue-count"></span>
      <span class="grow"></span><button id="clear-done" class="btn subtle sm">Clear finished</button></div>
    <div id="queue" class="list"></div>
  </section>
  <section class="pane log-pane" aria-label="Log">
    <div class="log-head pane-head"><svg class="ic"><use href="#i-term"/></svg><span class="p-title">Log</span>
      <span class="grow"></span><button id="clear-log" class="btn subtle sm">Clear log</button>
      <button id="dock-toggle" class="btn icon sm" aria-label="Collapse queue and log" aria-pressed="false" title="Collapse">…i-chevron…</button></div>
    <pre id="log" role="log" aria-live="off"></pre>
  </section>
</footer>
```

- `.pane`: card; `display: grid; grid-template-rows: 32px minmax(0,1fr); min-height: 0; overflow: hidden`.
- `.pane-head`: flex, gap 8, padding `0 6px 0 10px`, `border-bottom: 1px solid var(--stroke)`, `.p-title` 12px/600 `--ink-2`. `.count`: neutral pill with the number of listed tasks (hidden when 0). Note: `.log-head span { flex: 1 }` from the old CSS is dropped; use `.grow`.
- `body.dock-collapsed`: panes show heads only (`.pane { grid-template-rows: 32px 0 }`), chevron rotates 180°; state persists in `localStorage["burno.dock"]`.

**Queue row** (built by `taskRow`; same children, new classes/attributes):

```html
<div class="item task" data-state="running">
  <span class="name">#3 Burn data</span>
  <span class="state running">running</span>
  <div class="bar"><div></div></div>
  <span class="stat">Writing 42.0% 5.9x buf 98% drv 96%</span>
  <button class="btn subtle sm" title="Cancel">Cancel</button>
</div>
```

- Row: `display: grid; grid-template-columns: minmax(90px, 1fr) auto 120px minmax(0, 1.4fr) auto; align-items: center; gap: 10px; height: 34px; padding: 0 6px 0 10px; border-bottom: 1px solid var(--stroke)` (none on last); hover `--hover`.
  - Two-line variant at window width < 1100: `grid-template-columns: minmax(0,1fr) auto auto; grid-template-areas: "name state cancel" "bar stat stat"`; height auto, padding `6px 6px 6px 10px`; bar 100px.
- `.name`: 13px, ellipsis; `title` = full text.
- `.state` pill: height 20, padding `0 8px`, radius pill, 12px, `text-transform: capitalize`, `::before` 6px dot in `currentColor`, gap 6:
  | state | text colour | background | note |
  |---|---|---|---|
  | `queued` | `--ink-2` | `--neutral-tint` | |
  | `running` | `--accent-text` | `--accent-tint` | dot pulses (opacity 1→.35, 1.2s ease-in-out infinite) |
  | `done` | `--ok` | `--ok-tint` | |
  | `failed` | `--danger` | `--danger-tint` | |
  | `cancelled` | `--ink-2` | `--neutral-tint` | |
- `.bar`: height 4, radius 2, track `--neutral-tint`; `> div` fill `--accent`, `transition: width .2s linear`. By row state: `done` → `--ok`; `failed` → `--danger`; `cancelled` → `--ink-3`; `queued` → empty.
- `.stat`: 12px `--ink-2`, tabular numbers, single line, ellipsis, `title` = full text (multi-drive stats are long). For `failed`: colour `--danger` (the error text).
- Cancel button: subtle small; disabled when finished (existing logic) → then hidden visually (`visibility: hidden`) to quiet finished rows.
- **Empty**: `#queue:empty { display: grid; place-content: center; } #queue:empty::before { content: "No jobs yet. Burn, copy, read or scan to add one."; color: var(--ink-2); font-size: 12px; }` (overrides `.list:empty`).

**Log** `#log`: `margin: 0; padding: 6px 10px; overflow: auto; font: 12px/18px var(--font-mono); white-space: pre-wrap; word-break: break-word; user-select: text; color: var(--ink)`.
Line classes: `.info` `--ink-2`; `.warn` `--warn`; `.err` `--danger`; `.cmdline` `--accent-text`; default (`out`) `--ink`. Empty: `#log:empty::before { content: "Commands and reports appear here."; color: var(--ink-2); font-family: var(--font); }`.

### 4.14 Status bar — `div.statusbar`

```html
<div class="statusbar" role="status">
  <span class="pill" id="sb-version"></span>
  <span class="pill" id="sb-drives"></span>
  <span class="pill" id="sb-ticked"></span>
  <span class="pill warn hidden" id="sb-source"></span>
  <button class="pill link hidden" id="sb-update">Update available</button>
  <span class="grow"></span>
  <span class="pill live" id="sb-queue"><span class="dot"></span><span class="txt">Idle</span></span>
</div>
```

- Bar: height 28, flex, gap 6, padding `0 var(--edge) 6px`, align centre.
- `.pill`: height 22, padding `0 10px`, radius pill, 12px `--ink-2`, `border: 1px solid var(--stroke); background: var(--layer)`; tabular numbers; `white-space: nowrap`.
  - `.warn`: text `--warn`, bg `--warn-tint`, border transparent.
  - `.link` (button): text `--accent-text`; hover bg `--hover-strong`; focus ring. Click → `showTab('tools')`.
  - `.live .dot`: 6px circle; colour by `data-state` on the pill: `idle` `--ink-3`, `busy` `--accent` (pulsing as the running state dot), `error` `--danger`.
- Content:
  | Pill | Text | Source |
  |---|---|---|
  | `#sb-version` | same string as `#upd-ver` (`BurnO 0.9.0` / `… (portable)`) | `update_info` in `start()` |
  | `#sb-drives` | `N drive` / `N drives` / `No drives` | `state.drives.length` |
  | `#sb-ticked` | `N ticked for burning` (hidden when 0 drives) | `state.selected.size` |
  | `#sb-source` | `Simulated drives` (mock) / `Virtual drives` (virtual); hidden for native | `#source` value → also set `body.dataset.source` |
  | `#sb-update` | `Update available` — shown when `update_check` returns an update | existing `upd-check` handler |
  | `#sb-queue` | running: `TITLE #ID · PCT%` (`busy`); else queued only: `N queued` (`busy`); else last finished failed: `Last job failed` (`error`); else `Idle` | `state.tasks` + the row's mean pct |
- < 1000px: `#sb-ticked` hidden.

---

## 5. Per-tab layout and Tips

Tips are static HTML (`<ul data-tip="…">` in the details pane). Text below is final copy.

### Data — `#tab-data`
Head: "Data project" · `#data-count` · `#data-clear` (subtle, `i-trash`, "Clear").
Body: drop zone (flex 1, min 112px) with `#data-list` → `.row`: `#data-add-files` (`i-plus`), `#data-add-folder` (`i-folder-plus`) →
`.grid`: `#data-label`, `#data-udf`, `#data-video`, then the three checks `#data-multisession`, `#data-keep-folder`, `#data-no-joliet` →
`details` "Bootable disc" with `#data-boot`, `#data-efi`. Burn panel below.

Tips:
- Drop files and folders on the list, or use Add files / Add folder.
- Tick several drives on the left to burn the same disc on each at once.
- The line next to Burn is the exact `burno` command; it also goes to the log.
- "Simulate" runs the burn with the laser off and does not ask for confirmation.
- Drop a `.burno` file anywhere to open a saved project.

### Audio CD — `#tab-audio`
Head: "Audio CD" · `#audio-count` · `#audio-clear`.
Body: drop zone with `#audio-list` (numbered, reorder buttons) → `.row`: `#audio-add` (`i-plus`) →
`.grid`: `#audio-gap`, `#audio-cdtext` (check), `#audio-title`, `#audio-performer`, `#audio-mcn`. Burn panel below.

Tips:
- One file is one track: WAV, FLAC, MP3 or Ogg.
- Use the arrows on a row to change the track order.
- "CD-Text from tags" writes titles from the files' tags; album title and artist are set here.
- The catalog number (MCN) is 13 digits and optional.

### Image — `#tab-image`
Head: "Burn an image" · `#image-browse` ("Choose image", `i-open`).
Body: drop zone holding `#image-path` as a file row + hint. Burn panel below.

Tips:
- Accepts ISO, IMG, CUE, NRG, MDS and CCD images.
- Drop the image here or use Choose image.
- Tick several drives on the left to burn the image on each at once.
- Press Disc info first so the speed list shows what this disc supports.

### Copy — `#tab-copy`
Head: "Copy a disc".
Body: a centred flow row — `label From #copy-from` · `i-arrow-right` (20px, `--ink-3`, hidden when the row wraps) · `label To #copy-to` —
then `.grid`: `#copy-speed`, `#copy-keep` → `.row` right-aligned: `#copy-go` (accent, "Copy disc").

Tips:
- Pick the drive to read from and the drive to write to.
- Leave Write speed empty for the maximum.
- Fill in "Keep the image at" to keep the image file that the copy makes.

### Read / Rip — `#tab-read`
Head: "Read and rip" + caption "Uses the highlighted drive".
Three `.section` cards:
1. `i-disc` **Data disc to ISO** — desc "Save a data disc as an ISO file." — `.grid`: `#read-out` + `#read-browse` on one line (`.field-row`: input flex 1 + button), `#read-skip` → `#read-go` (accent, "Read").
2. `i-layers` **CD image (BIN/CUE, CCD, MDS, NRG)** — desc "Raw CD image; the file extension picks the format." — `#dump-out` + `#dump-browse`, `#dump-sub` → `#dump-go` (accent, "Dump").
3. `i-list` **Audio CD to files** — desc "Rip tracks to FLAC or WAV." — `#rip-dir` + `#rip-browse`, `#rip-format`, `#rip-tracks`, `#rip-offset`, `#rip-ar` → `#rip-go` (accent, "Rip").
In each card the accent button sits bottom-right of `.s-body` (`.row { justify-content: flex-end }`).
`.field-row`: `display: flex; gap: 6px; align-items: end` — the `<label>` flexes, the Choose button keeps its width.

Tips:
- All three read from the highlighted drive in the list on the left.
- "Zero-fill unreadable blocks" keeps reading past damaged sectors.
- Tracks: leave empty for all, or list them like 1,3,5.
- Read offset "auto" lets BurnO choose; AccurateRip checks the rip against other people's results.

### Scan — `#tab-scan`
Head: "Quality scan" · `#scan-go` (accent, "Scan disc").
Body: `.grid`: `#scan-speed`, `#scan-noc2` → `#scan-chart` → `p.legend` → `#scan-summary`.

Tips:
- Reads the whole disc in the highlighted drive and charts the result.
- Line: read speed. Bars: C2 errors per second. Red bands: unreadable areas.
- Tick "No C2 pointers" if the drive cannot report C2 errors on CDs.
- A lower read speed can give a steadier scan.

### Erase — `#tab-erase`
Head: "Erase or format".
Body: one `.infobar.danger-zone` card (`background: var(--danger-tint); border: 1px solid color-mix(in srgb, var(--danger) 30%, transparent); border-radius: var(--r-lg); padding: 14px; display: grid; grid-template-columns: 36px 1fr; gap: 12px`):
danger-tinted tile with `i-warn`; the existing paragraph ("Erase a CD-RW or DVD-RW, or format a DVD+RW, DVD-RAM or BD-RE. Everything on the disc is lost.", `--ink`, the last sentence weight 600); `#erase-full` check; `.row`: `#erase-go`, `#format-go` (both `.danger`). Add a caption under the buttons, 12px `--ink-2`: "Works on the highlighted drive. You are asked to confirm."

Tips:
- Erase is for CD-RW and DVD-RW. Format is for DVD+RW, DVD-RAM and BD-RE.
- "Full" wipes the whole disc and takes much longer.
- You are asked to confirm before anything is erased.

### Tools — `#tab-tools`
Head: "Tools".
Five `.section` cards (controls in `.s-body` `.row`):
1. `i-check` **Verify disc against an image** — "Compares the disc in the highlighted drive with an image file." — `#verify-image` (flex), `#verify-browse`, `#verify-go`.
2. `i-tag` **Checksums** — "Hashes of the disc or of any file; results go to the log." — `#hash-disc`, `#hash-file`.
3. `i-refresh` **Convert a CD image** — "Between CUE, CCD, MDS, NRG and ISO." — `#conv-in` + `#conv-in-browse`, `i-arrow-right`, `#conv-out` + `#conv-out-browse`, `#conv-go`.
4. `i-disc` **Make an ISO from the Data project** — "Uses the files and settings on the Data tab." — `#mkiso-go`.
5. `i-info` **Updates** — `#upd-ver` as the description line — `#upd-check`, `#upd-install` (accent when shown), `#upd-msg` below (12px `--ink-2`).

Tips:
- Verify and "Hash the disc" use the highlighted drive.
- Results are printed in the log at the bottom.
- "Save as ISO" builds the Data tab's project into a file instead of burning it.
- Updates install only when the queue is empty.

---

## 6. Migration checklist

### 6.1 Every existing id / hook → new place

| id / hook | New place | Notes |
|---|---|---|
| `#source` | top bar `.source-field` | borderless select inside the field |
| `#virt-specs` | top bar `.source-field`, after `#source` | `.hidden` toggle unchanged; drop `size` |
| `#refresh` | top bar `.top-actions` | icon button |
| `#open-project`, `#save-project` | top bar `.top-actions` | icon + label; icon-only < 1120 |
| `#drives` | rail | richer cards (4.4) |
| `[data-quick]` ×4 (`media`, `info`, `eject`, `load`) | rail `.quick` | 2×2 grid |
| `#media` | details pane, inside `details#raw-report` | still receives the raw text |
| `#tabs`, `#tabs button[data-tab]` ×8, `.on` | `nav#tabs` between top bar and vitals | plus `#details-toggle` (no `data-tab`) |
| `.tab`, `#tab-data … #tab-tools`, `.on` | `.content` card in `.work` | |
| `.drop[data-drop]` ×3, `.over` | inside `#tab-data/-audio/-image` | new `.has-items` |
| `#data-list`, `#audio-list` | inside their `.drop` | |
| `#data-add-files`, `#data-add-folder` | Data, row under the drop zone | |
| `#data-clear` | Data tab head (right) | |
| `#data-label`, `#data-udf`, `#data-video`, `#data-multisession`, `#data-keep-folder`, `#data-no-joliet` | Data `.grid` | |
| `#data-boot`, `#data-efi` | Data `details` "Bootable disc" | |
| `#audio-add` | Audio, row under the drop zone | |
| `#audio-clear` | Audio tab head | |
| `#audio-gap`, `#audio-cdtext`, `#audio-title`, `#audio-performer`, `#audio-mcn` | Audio `.grid` | |
| `#image-path` | Image drop zone (file row) | |
| `#image-browse` | Image tab head | |
| `#burn-settings` | `.work`, after `.content` (moved after all tabs in the DOM) | `.hidden` toggle unchanged |
| `#burn-speed`, `#burn-verify`, `#burn-test`, `#burn-tao` | burn panel `.burn-opts` | |
| `#burn-no-opc`, `#burn-no-bufe`, `#burn-overburn`, `#burn-layer` | burn panel `details.advanced` | |
| `#burn-cmd` (+ `.err`) | burn panel `.cmd-box` | |
| `#burn-go` | burn panel `.action-row` (right) | |
| `#copy-from`, `#copy-to` (`.drive-select`) | Copy flow row | |
| `#copy-speed`, `#copy-keep`, `#copy-go` | Copy | |
| `#read-out`, `#read-skip`, `#read-browse`, `#read-go` | Read / Rip, section 1 | |
| `#dump-out`, `#dump-sub`, `#dump-browse`, `#dump-go` | Read / Rip, section 2 | |
| `#rip-dir`, `#rip-format`, `#rip-tracks`, `#rip-offset`, `#rip-ar`, `#rip-browse`, `#rip-go` | Read / Rip, section 3 | |
| `#scan-speed`, `#scan-noc2` | Scan `.grid` | |
| `#scan-go` | Scan tab head | |
| `#scan-chart`, `.legend`/`.sw.*`, `#scan-summary` | Scan body | token colours |
| `#erase-full`, `#erase-go`, `#format-go` | Erase danger card | |
| `#verify-image`, `#verify-browse`, `#verify-go` | Tools section 1 | |
| `#hash-disc`, `#hash-file` | Tools section 2 | |
| `#conv-in`, `#conv-in-browse`, `#conv-out`, `#conv-out-browse`, `#conv-go` | Tools section 3 | |
| `#mkiso-go` | Tools section 4 | |
| `#upd-ver`, `#upd-check`, `#upd-install`, `#upd-msg` | Tools section 5 | version mirrored in `#sb-version` |
| `#queue` | dock, left pane | |
| `#clear-done` | dock, queue pane head | |
| `.log-head`, `#clear-log` | dock, log pane head | |
| `#log` (+ line classes `warn`/`err`/`info`/`cmdline`) | dock, right pane | |
| `.hidden` | unchanged (`display: none !important`) | |
| `.grow`, `.row`, `.grid`, `.check`, `.panel`, `.list`, `.item`, `.name`, `.sub`, `.state`, `.bar`, `.stat`, `.path`, `.cmd`, `.report`, `.hint`, `.muted`, `.primary`, `.danger`, `.disc`, `.brand` | kept, restyled | |

New ids (none collide): `drive-count`, `details-toggle`, `details-close`, `v-drive`, `v-disc`, `v-speed`, `v-buffer`, `v-queue`,
`data-count`, `audio-count`, `burn-target`, `report-icon`, `report-title`, `tips`, `report-rows`, `raw-report`,
`queue-count`, `dock-toggle`, `sb-version`, `sb-drives`, `sb-ticked`, `sb-source`, `sb-update`, `sb-queue`.

### 6.2 app.js changes (small, behaviour-preserving)

All invokes, events, command building, confirmations and project I/O stay exactly as they are.

1. **Helper** `icon(name)`: `createElementNS('http://www.w3.org/2000/svg','svg')` with class `ic`, `aria-hidden="true"`, child `use` with `href = '#i-' + name`.
2. **State additions**: `media: new Map()` (drive index → parsed report), `report: null` (`{cmd, drive, text}`), `spark: {speed: [], buffer: []}`, `lastScan: null`.
3. **`renderDrives`**: build the card of 4.4 (classes `item drive`, `current` instead of the inline font weight, `err`); `.name` = `r.name`; new `.d-model` = `` `${r.vendor} ${r.product}`.trim() ``; `.sub` = error text, or a `.chip` with `r.medium`; `role="option"`, `aria-selected`, `tabindex="0"`, keydown Enter/Space → same as click (ignore when the event target is the checkbox). Message / empty items get `rail-msg`. Drop cached `state.media` entries for drives that vanished or whose `medium` changed. Set `#drive-count`. End with `renderVitals(); renderStatus();` (checkbox `onclick` too).
4. **`quick`**: on `media` success `state.media.set(drive, parseReport(text))`; for `media`/`info` (success or error) set `state.report` and call `renderReport()`; when invoked from a quick button or a drive click at < 1000px set `document.body.dataset.details = 'open'`. Then `renderVitals()`.
5. **New `parseReport(text)`**: header lines up to the first blank line → object by known keys
   (`Vendor data`, `Media ID`, `Book type`, `Layer 0`, `Medium`, `Status`, `Sessions`, `ATIP`, `Used`, `Free`, `Speeds`, `Drive`, `Vendor`, `Product`, `Revision`, `Interface`, `Serial`, `Ready`; match `line.startsWith(key + ' ')`, longest key first, value = rest trimmed);
   plus `usedBlocks`/`freeBlocks` (leading integer), `usedText`/`freeText` (text in brackets), `tracks`/`profiles`/`features` (line counts of the sections after `Tracks:`, `Profiles (* = current):`, `Features (* = current):`; the tracks table's column-header line is not counted), `warnings` (lines starting `warning:`).
6. **New `renderReport()`**: fills `#report-title`, `#report-icon`, `#report-rows` per 4.11 from `state.report`; error → InfoBar; opens `#raw-report` if no rows.
7. **New `renderVitals()`** (4.3) and **`renderStatus()`** (4.14). Call from: `renderDrives`, `quick`, `onTask`, and `onProgress` (coalesce with `requestAnimationFrame`; push to `state.spark` on `speed` / `buffer` events of the running task; clear the buffers when a task finishes).
8. **`onTask`**: `r.row.dataset.state = t.state`; set `r.stat.title`; update `#queue-count`; when finished, after `refreshDrives()` also re-read the active drive's disc report into `state.media` (and into `#media` only if `state.report?.cmd === 'media'`), so the Disc card is not stale after a burn or erase.
9. **`taskRow`**: add class `task` to the row, classes `btn subtle sm` to Cancel, `title` on the name. Structure otherwise unchanged.
10. **`onProgress`**: also set `r.stat.title = r.stat.textContent`.
11. **`renderList`**: toggle `.has-items` on the parent `.drop`; row markup of 4.9 (`.no`, `.f-base`/`.f-dir`, icon buttons with `title` + `aria-label` replacing the `↑ ↓ ✕` text); set `#data-count` / `#audio-count`. **`setImage`**: toggle `.has-items` on the image drop zone.
12. **`updatePreview`**: also set `#burn-target` from `state.selected` (runs on every tab; the early return for non-burn tabs stays after it).
13. **`showTab`**: `document.body.dataset.tab = name`; set `aria-selected` on the tab buttons; select tab buttons with `#tabs button[data-tab]`.
14. **`wire`**: tabs loop uses `#tabs button[data-tab]`; Left/Right/Home/End on `#tabs`; `#details-toggle` / `#details-close` / Esc toggle `body.dataset.details` (and `aria-pressed`); `#dock-toggle` toggles `body.dock-collapsed` (persist in `localStorage`); `#tips` `toggle` event persists; `#sb-update` click → `showTab('tools')`; in the `upd-check` handler toggle `#sb-update` with `#upd-install`.
15. **`applySource` / `start`**: `document.body.dataset.source = mode`; `start` also fills `#sb-version` with the `#upd-ver` string and restores the dock/tips state.
16. **`drawScan`**: token colours, DPR scaling, `state.lastScan` + redraw on theme change (4.12). Chart maths unchanged.

`localStorage` use is optional sugar; wrap in `try/catch` and fall back to defaults.

---

## 7. Accessibility

- **Contrast** (target WCAG 2.1 AA; ratios below are estimates against the effective card background — re-check with a contrast tool during implementation and darken/lighten the token, not the component, if one falls short):
  - Body text `--ink` and secondary `--ink-2` ≥ 4.5:1 in both themes; `--ink-3` was raised to `#666a7a` / `#868a98` for the same reason and is the lightest colour allowed for text.
  - Accent button: `--on-accent` on `--accent` ≥ 4.5:1 in both themes. Accent as text uses `--accent-text`, never `--accent` in light theme.
  - State text (`--ok`, `--warn`, `--danger`) is used on its own tint or the card background at ≥ 4.5:1; metric colours (`--m-*`) are for dots, lines, bars and icon tiles only (≥ 3:1 as graphics), never for body text.
  - State is never colour-only: queue pills carry the state word, the drive error shows text + warning icon, the buffer figure shows the number, the chart has a text legend.
- **Focus**: every interactive element shows `outline: 2px solid var(--accent); outline-offset: 2px` on `:focus-visible` (text inputs: the 2px accent bottom stroke; the source field: `:focus-within` border). Never remove outlines without a replacement. `@media (forced-colors: active)`: use system colours, restore native outlines, give cards a `1px solid CanvasText` border, keep check marks via `forced-color-adjust: auto`.
- **Keyboard order** (= DOM order): source select → virtual specs → Refresh → Open → Save → tabs (one tab stop; arrows move, roving `tabindex`) → details toggle → drive cards (checkbox, then card; Enter/Space selects) → Disc info, Drive info, Eject, Close tray → active tab's controls → burn panel (speed, options, Advanced, Burn) → details pane (Tips summary, Raw report summary) → Clear finished → queue Cancel buttons → Clear log → dock toggle → status-bar update pill. Esc closes the details flyout and returns focus to `#details-toggle`. File-row buttons are reachable by Tab and become visible on focus.
- **Semantics**: `role="tablist"/"tab"/"tabpanel"` with `aria-selected` and `aria-controls`; `#drives` `role="listbox"` with `role="option"` + `aria-selected` for the active drive; icon-only buttons have `aria-label` + `title`; decorative SVGs `aria-hidden="true"`; `#log` `role="log"` (`aria-live="off"` to avoid flooding; the status bar is `role="status"` and announces queue changes); each `.bar` gets `role="progressbar"` with `aria-valuenow` (0–100) updated with the width.
- **Target size**: controls 32px high (24px minimum for dense row buttons, with ≥ 4px spacing).
- **Reduced motion**: `@media (prefers-reduced-motion: reduce) { *, *::before, *::after { transition-duration: 0.01ms !important; animation: none !important; } }` — no pulsing dots, no indicator/chevron animation, progress bars jump.
- **Text**: nothing below 12px; all text in `rem`-free px is acceptable for a fixed desktop webview, but the layout must survive 125% and 150% Windows display scaling (the webview scales the whole page; at 150% on a 1280px-wide screen the CSS width is ~853px — the 820–999 rules cover it).
- **Selection/copy**: command preview, log, spec values and raw report are selectable; other chrome is `user-select: none`.
