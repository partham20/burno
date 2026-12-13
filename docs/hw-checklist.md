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

## M1 — media information
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno media E:` blank CD-R | CD-R, empty, ATIP lead-out ≈ 79:59:74, free ≈ 359 849 | ☐ |
| 2 | blank DVD+R | DVD+R, empty, MID matches dvd+rw-mediainfo, speeds listed | ☐ |
| 3 | blank DVD-R | MID (e.g. `CMC MAG. AM3`) matches other tools | ☐ |
| 4 | blank BD-R | MID (e.g. `VERBAT/IMe`) matches; free ≈ 12 219 392 | ☐ |
| 5 | pressed audio CD | finalized, tracks audio, TOC lead-out matches other tools | ☐ |
| 6 | mixed-mode / CD-Extra disc | track modes and sessions correct | ☐ |
| 7 | pressed DVD-Video / BD-ROM | finalized, book type DVD-ROM, capacity correct | ☐ |
| 8 | DVD+RW / BD-RE | random-access, erasable, formatted capacity | ☐ |
| 9 | appendable multisession CD-R | sessions > 1, last session state, open NWA | ☐ |
| 10 | `burno eject E:` / `load E:` | tray moves; `load` on slot-in drive gives clean error | ☐ |
| 11 | `lock E:` then press eject button | tray stays shut; `unlock` restores | ☐ |
| 12 | `media` right after inserting a disc | no spurious UNIT ATTENTION error | ☐ |
| 13 | drive hidden from Explorer (no letter) | listed as `CdRomN` | ☐ |
| 14 | M-DISC DVD/BD | `(M-DISC)` shown | ☐ |
