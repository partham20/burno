# UI redesign (Argus-style) — progress

Branch `ui-argus-redesign`. Goal: redo the desktop UI (`crates/gui/ui`) using Argus (github.com/Ray-lea/Argus) as a *visual* reference only. Fable wrote the spec, Opus implements it.

## Log
- 2026-12-19: Design spec `docs/ui/DESIGN.md` written (Fable). Dev mock backend + screenshot script added in `crates/gui/dev/` (not shipped; `frontendDist` is `ui`).
- Next: implement `index.html`, `style.css`, `app.js` per DESIGN.md §6 checklist (Opus).
- 2026-12-19: Implemented (Opus): `index.html` (new layout, all old ids kept), `style.css` (tokens, components, responsive, a11y), `app.js` (DESIGN.md §6.2 items 1-16). Added `crates/gui/dev/smoke.mjs`: browserless smoke test (tiny DOM, runs app.js against the mock; `node crates/gui/dev/smoke.mjs`). Passing.
- Next: visual review with real screenshots (`shoot.mjs`) on a machine with Chromium; contrast spot-checks; check WebKitGTK (Linux) for `:has()` / container queries.

## Notes for whoever continues
- All element ids from the old `index.html` stay (DESIGN.md §6 maps each one).
- Screenshots: `NODE_PATH=<playwright dir> node crates/gui/dev/shoot.mjs OUT` with a Chromium that Playwright can find. Not possible in the cloud session that made this branch (browser download blocked there).
