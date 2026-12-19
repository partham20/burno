# UI redesign (Argus-style) — progress

Branch `ui-argus-redesign`. Goal: redo the desktop UI (`crates/gui/ui`) using Argus (github.com/Ray-lea/Argus) as a *visual* reference only. Fable wrote the spec, Opus implements it.

## Log
- 2026-12-19: Design spec `docs/ui/DESIGN.md` written (Fable). Dev mock backend + screenshot script added in `crates/gui/dev/` (not shipped; `frontendDist` is `ui`).
- Next: implement `index.html`, `style.css`, `app.js` per DESIGN.md §6 checklist (Opus).

## Notes for whoever continues
- All element ids from the old `index.html` stay (DESIGN.md §6 maps each one).
- Screenshots: `NODE_PATH=<playwright dir> node crates/gui/dev/shoot.mjs OUT` with a Chromium that Playwright can find. Not possible in the cloud session that made this branch (browser download blocked there).
