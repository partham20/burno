# UI redesign (Argus-style) — progress

Branch `ui-argus-redesign`. Goal: redo the desktop UI (`crates/gui/ui`) using Argus (github.com/Ray-lea/Argus) as a *visual* reference only. Fable wrote the spec, Opus implements it.

## Log
- 2026-12-19: Design spec `docs/ui/DESIGN.md` written (Fable). Dev mock backend + screenshot script added in `crates/gui/dev/` (not shipped; `frontendDist` is `ui`).
- Next: implement `index.html`, `style.css`, `app.js` per DESIGN.md §6 checklist (Opus).
- 2026-12-19: Implemented (Opus): `index.html` (new layout, all old ids kept), `style.css` (tokens, components, responsive, a11y), `app.js` (DESIGN.md §6.2 items 1-16). Added `crates/gui/dev/smoke.mjs`: browserless smoke test (tiny DOM, runs app.js against the mock; `node crates/gui/dev/smoke.mjs`). Passing.
- 2026-12-19: Contrast pass (DESIGN.md §7): dark `--ink-3` -> `#9094a2`, dark `--danger` -> `#ff7b6e` (+ tint/hover); vitals figure line 34px so the disc bar clears the sub line. `cargo test -p burno-gui` passes.
- Next: visual review with real screenshots (`shoot.mjs`) on a machine with Chromium; contrast spot-checks; check WebKitGTK (Linux) for `:has()` / container queries.

## Notes for whoever continues
- All element ids from the old `index.html` stay (DESIGN.md §6 maps each one).
- Screenshots: `NODE_PATH=<playwright dir> node crates/gui/dev/shoot.mjs OUT` with a Chromium that Playwright can find. Not possible in the cloud session that made this branch (browser download blocked there).
- Browserless check: `node crates/gui/dev/smoke.mjs` (no dependencies). It cross-checks every `$('id')` / `on('id')` of app.js against index.html, CSP rules (no inline script, no `on*=`), sprite icons, then runs start-up, tabs (+ arrow keys), file lists, drive ticks/clicks, Drive info, details/dock toggles, progress/task events and source switching against the mock. Extend it when adding UI behaviour.

## Implementation notes / deviations from DESIGN.md
- Disc info / Drive info *buttons* open the details pane at any width (a collapsed pane would otherwise hide the result); a drive-card click opens it only below 1000px, as specced.
- Status-bar "Last job failed" uses the job that finished last (finish order), not the highest id.
- A `warning:` line in a report shows as a warning-coloured InfoBar (the error InfoBar stays red).
- Tab buttons got ids `tabbtn-*` for `aria-labelledby`; image drop zone wraps `#image-path` in `.file-row` with an `i-file` tile.
- Uses `:has()` (source field width, burn-panel row) and a container query (copy-flow arrow); both degrade harmlessly where unsupported.

- 2026-12-19: PR #21 opened. Live preview page (mock backend) made for the owner. Waiting on his review; no merge without his yes.
