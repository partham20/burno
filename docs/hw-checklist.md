# Real-hardware checklist

Tick only after running on a real drive. Record: drive vendor/model/firmware, connection (SATA / USB bridge model),
medium (type + MID if known), Windows version, admin or not, and attach the `--trace` log.

## M0 — drive discovery
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno drives` with one SATA drive, no disc | drive listed, `medium: none` | ☐ |
| 2 | same, as normal user (not admin) | works, or clear access-denied error | ☐ |
| 3 | `burno drives` with a USB external drive | listed; no hang | ☐ |
| 4 | `burno info E:` no disc | INQUIRY fields match Device Manager; `Ready no (NOT READY 3A/0x …)` | ☐ |
| 5 | `burno info E:` with CD-R / DVD±R / BD-R blank | correct current profile marked `*` | ☐ |
| 6 | `burno info E:` with pressed DVD / BD-ROM | profile 0010h / 0040h current | ☐ |
| 7 | tray open | `Ready no (… 3A/02 tray open)` | ☐ |
| 8 | `burno --trace info E: 2> m0.log` | CDB/sense dump present; 2 GET CONFIGURATION calls (8 B then full) | ☐ |
| 9 | feature list vs drive spec sheet (CD TAO/SAO, DVD-R write, BD write) | matches | ☐ |
| 10 | two drives at once | both listed, indexes stable | ☐ |
