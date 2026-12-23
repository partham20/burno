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

## M2 — read, speed, verify
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno read E: dvd.iso` pressed DVD | image SHA-256 matches another ripper (e.g. ImgBurn) | ☐ |
| 2 | same with BD-ROM (non-AACS data disc) | matches | ☐ |
| 3 | CD-ROM mode 1 | matches; no run-out warning on pressed disc | ☐ |
| 4 | TAO CD-R written by other software | 2-block run-out trimmed, image still mounts | ☐ |
| 5 | scratched disc, `--skip-errors` | bad LBAs listed, rest of image intact | ☐ |
| 6 | `--speed 4` on DVD | drive audibly slower; `--trace` shows `B6` accepted | ☐ |
| 7 | `burno speed E: max` | restores | ☐ |
| 8 | `burno verify E: dvd.iso` after #1 | OK | ☐ |
| 9 | Ctrl-C during read | stops within a second, partial file removed | ☐ |
| 10 | throughput: 4.7 GB DVD | time comparable to other tools | ☐ |

## M3 — burn DVD/BD
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno burn E: x.iso --dry-run` blank DVD+R | plan shows DvdPlus, LBA 0, free ≈ 2295104 | ☐ |
| 2 | burn 1 GB ISO to DVD+R | finishes, verify OK, disc mounts in Windows, SHA-256 = `burno hash x.iso` | ☐ |
| 3 | DVD-R blank (DAO) | `--trace` shows `55` p05 WT=2, `53` RESERVE, no `5B`; disc finalized | ☐ |
| 4 | DVD-RW `--test` | completes, disc still blank in `burno media` | ☐ |
| 5 | DVD+R `--multisession`, then second burn | second session at NWA after first; both readable (`burno media`) | ☐ |
| 6 | BD-R 25 GB | verify OK; close time noted | ☐ |
| 7 | DVD+RW / BD-RE overwrite | verify OK; DVD+RW readable in another drive (background format stopped) | ☐ |
| 8 | DVD+R DL ~6 GB | crosses the layer break, verify OK (layer break chosen by drive) | ☐ |
| 9 | Ctrl-C mid-burn | stops within seconds, no CLOSE issued, drive usable afterwards | ☐ |
| 10 | Explorer window open on the drive during burn | exclusive-lock warning or lock taken; burn still OK | ☐ |
| 11 | `--speed 4` | `B6` accepted, slower write | ☐ |
| 12 | buffer line | `drv %` values plausible (not stuck at 0/100) | ☐ |

## M4 — CD data
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | blank CD-R, `burno burn E: x.iso` | SAO; verify OK; mounts in Windows; hash = image hash | ☐ |
| 2 | `--trace`: first `2A` | LBA FFFFFF6A (−150), cue `5D` accepted | ☐ |
| 3 | CD-R `--multisession`, then second burn | session 2 TAO at the NWA the drive reports; `burno media` lists 2 sessions | ☐ |
| 4 | Windows sees session 2 contents | note result (Mode 1 multisession may show only session 1 until M6/M7) | ☐ |
| 5 | CD-RW `--test` | completes, disc stays blank | ☐ |
| 6 | `--incremental` on blank CD-R | TAO, `5B` func 1 then 2, finalized | ☐ |
| 7 | 700 MB image on 80 min CD-R | fits, verify OK; 703 MB refused with free-space error | ☐ |

## M5 — erase and format
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | used CD-RW, `burno erase E:` | done in < 2 min; `burno media` shows blank | ☐ |
| 2 | CD-RW `--full` | progress moves; blank afterwards | ☐ |
| 3 | DVD-RW quick erase, then burn | burn OK | ☐ |
| 4 | DVD-RW `burno format E:` | profile 0013h (restricted overwrite); overwrite burn OK | ☐ |
| 5 | new DVD+RW, burn without format | refused with "run burno format" | ☐ |
| 6 | DVD+RW `burno format E:` then burn | burn OK, readable in another drive | ☐ |
| 7 | new BD-RE quick format | finishes in minutes; burn OK | ☐ |
| 8 | BD-RE `--full` | certification runs, progress shown (note time) | ☐ |

## M6 — files and folders
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno mkiso x.iso <folder>`, mount in Windows | long names, folder tree and file contents match | ☐ |
| 2 | `burno burn E: <folder>` on DVD+R | verify OK; Explorer shows Joliet names | ☐ |
| 3 | same disc on Linux (`mount`) | Joliet names visible (no Rock Ridge yet) | ☐ |
| 4 | folder with a 5 GB file on DVD+R DL / BD-R | multi-extent file copies back with same hash on Windows and Linux | ☐ |
| 5 | Debian/Ubuntu ISO extracted, rebuilt with `--boot isolinux/isolinux.bin --boot-info-table --efi boot/grub/efi.img` (paths as in that ISO) | boots in BIOS mode on real PC or VM from the burned disc | ☐ |
| 6 | same disc, UEFI | boots in UEFI mode | ☐ |
| 7 | 1000-file folder on CD-R | SAO, verify OK, all files readable | ☐ |

## M7 — UDF and multisession
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno mkiso --udf x.iso <folder>`, mount in Windows | Explorer shows UDF (Properties → File system: UDF) and all files | ☐ |
| 2 | same with `--udf 2.01`, mount on Linux and macOS | mounts as udf, files match | ☐ |
| 3 | BD-R or DVD+R DL with a 6 GB file (UDF on automatically) | file copies back, same hash, on Windows and Linux | ☐ |
| 4 | DVD+R: `burno burn E: a --multisession`, then `burno burn E: b --multisession` | second run prints Import; Explorer shows files of a and b | ☐ |
| 5 | CD-R same as 4 | Import line; both folders visible on Windows and Linux | ☐ |
| 6 | third session replaces a file from the first | new contents shown | ☐ |
| 7 | `--udf --multisession` | refused before writing | ☐ |

## M8 — Audio CD, CD-Text, BIN/CUE
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno audio E: a.wav b.flac c.mp3 --cd-text --title "Test"` on CD-R | plays in a CD player; titles show on a CD-Text player / in foobar2000 | ☐ |
| 2 | same with `--gap 0` | gapless between tracks | ☐ |
| 3 | `--mcn` and a cue with ISRC, then read back with another tool (e.g. EAC "Detect ISRC") | MCN/ISRC match | ☐ |
| 4 | `burno audio E: … --tao` | plays; 2 s gaps; warning that CD-Text was left out | ☐ |
| 5 | `burno burn E: game.cue` (MODE2/2352 PS1 or VCD image) | image re-ripped matches the BIN | ☐ |
| 6 | mixed-mode cue (MODE1 + AUDIO) | data track mounts, audio plays | ☐ |
| 7 | CD-Extra: `burno audio E: … --multisession`, then `burno burn E: folder` | player plays audio; Explorer shows the folder | ☐ |
| 8 | `--test` audio burn | nothing recorded, disc still blank | ☐ |

## M9 — Rip, dump, copy
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno rip E: out` on a pressed audio CD in the AccurateRip DB | offset found, every track "AR accurate" | ☐ |
| 2 | same CD, `--offset N` with the drive's known offset, `--format wav` | WAV bit-identical to an EAC secure rip | ☐ |
| 3 | scratched CD | suspect sectors listed in rip.log; recovered count > 0 | ☐ |
| 4 | CD with hidden track / pregaps | cue INDEX 00 matches EAC's cue | ☐ |
| 5 | CD with MCN/ISRC/CD-Text | values in cue and FLAC tags | ☐ |
| 6 | `burno dump E: game.cue --sub` on a PS1/mixed-mode CD | BIN matches a CloneCD/IsoBuster dump; .sub matches CloneCD .sub | ☐ |
| 7 | `burno copy E: F:` audio CD → CD-R | copy rips AR-accurate (same pressing CRCs) | ☐ |
| 8 | `burno copy E: E:` (one drive) | ejects, asks for blank, burns | ☐ |
| 9 | `burno audio E: … --verify-offset N` | "Verify track NN OK" for all tracks | ☐ |

## M10 — NRG, MDS, CCD, convert
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno burn E: x.nrg` with an NRG made by Nero (audio CD, DAO) | tracks, pregaps and CD-Text same as Nero's own burn | ☐ |
| 2 | `burno burn E: x.nrg` with a Nero TAO data image | disc mounts, files identical | ☐ |
| 3 | `burno burn E: x.mds` from Alcohol 120% (data CD) | disc identical to the source (`burno verify`) | ☐ |
| 4 | `burno burn E: x.ccd` from CloneCD (audio + data) | tracks and gaps match the source disc | ☐ |
| 5 | `burno dump E: d.nrg`, open in Nero / DAEMON Tools | mounts; audio plays; layout as source | ☐ |
| 6 | `burno dump E: d.mds --sub`, open in Alcohol / DAEMON Tools | mounts; data readable | ☐ |
| 7 | `burno dump E: d.ccd --sub`, open in CloneCD | opens; burning it in CloneCD works | ☐ |
| 8 | `burno convert x.nrg y.cue` then `burno burn E: y.cue` | same disc as burning x.nrg | ☐ |

## M11 — DL, overburn, M-DISC, parallel
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno media E:` with blank DVD+R DL | "Layer 0 … (maximum, not set yet)" | ☐ |
| 2 | `burno burn E: big.iso` (5–8 GB) on DVD+R DL | break in the middle; disc reads back; `burno media` shows break set | ☐ |
| 3 | same with `--layer-break N` | IsoBuster / ImgBurn shows L0 = N | ☐ |
| 4 | DVD-R DL burn of a 6 GB image | drive's break; verify OK | ☐ |
| 5 | BD-R DL 50 GB burn | verify OK | ☐ |
| 6 | `burno burn E: x.iso --overburn` on CD-R, image 1 min over | burn OK, last files read back (or drive refuses cleanly) | ☐ |
| 7 | DVD+R M-DISC on an M-DISC drive | "M-DISC" shown; written at 4x; verify OK | ☐ |
| 8 | `burno burn E:,F: x.iso` on two drives (SATA + USB) | both verify OK; progress for both | ☐ |
| 9 | Ctrl+C during a parallel burn | both drives stop; no close commands sent | ☐ |

## M12 — Video discs, UDF 2.50/2.60
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno burn E: Movie --video dvd` (single-layer DVD-Video folder) on DVD-R | plays in a standalone DVD player and VLC (disc menu works) | ☐ |
| 2 | same on DVD+R; check with IfoEdit / PgcEdit | VTS start sectors match | ☐ |
| 3 | DVD-Video 6–8 GB on DVD+R DL | break on a cell boundary (ImgBurn/IsoBuster shows L0); player crosses the break | ☐ |
| 4 | DVD-Video folder with lower-case names (made on Linux) | renamed; disc plays | ☐ |
| 5 | `burno burn E: Film --video bd` on BD-R | plays in a BD player / VLC; Windows Explorer shows BDMV, CERTIFICATE | ☐ |
| 6 | `burno burn E: data --udf 2.50` on BD-R and BD-RE | Windows, macOS and Linux mount it (UDF 2.50) | ☐ |
| 7 | same with `--udf 2.60` | mounts on Windows 10/11 and Linux | ☐ |

## M13 — Quality scan
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno scan E: --csv a.csv` on a clean pressed audio CD | C2 0, Unreadable 0, Result GOOD; CSV has one row per second of the disc | ☐ |
| 2 | same on a scratched CD; compare with Opti Drive Control / QPxTool C2 graph on the same drive | C2 counts in the same places (absolute numbers may differ: ODC uses vendor commands) | ☐ |
| 3 | drive that does not report C2 (check with `burno info` / EAC) | "C2 not read", scan completes | ☐ |
| 4 | `burno scan E:` on a burned DVD±R and BD-R | Unreadable 0 on a good burn; speed curve rises CAV-style (avg/min/max plausible) | ☐ |
| 5 | DVD with a known bad area | unreadable LBAs listed; `burno read --skip-errors` zero-fills the same LBAs | ☐ |
| 6 | `--speed 8` on CD and DVD | max speed in the result about 8x; drive back to max afterwards | ☐ |
| 7 | Ctrl+C during a scan | stops within a second; drive usable | ☐ |

## M14 — Desktop app
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | Start `burno-gui.exe` on Windows 10 and 11 | window opens; real drives listed with the loaded disc | ☐ |
| 2 | Data tab: drag a folder from Explorer, Burn on DVD±R | job runs with progress, speed and buffer; verify OK; disc readable in Explorer | ☐ |
| 3 | Tick two drives, burn the same project | both burn in parallel; both verify OK | ☐ |
| 4 | Audio tab: 3 FLAC files, CD-Text on, burn CD-R | plays in a CD player; titles shown | ☐ |
| 5 | Image tab: burn a .cue with audio tracks | same as `burno burn x.cue` | ☐ |
| 6 | Cancel during a burn | job stops, disc left as the CLI leaves it, drive usable | ☐ |
| 7 | Save project, close, drop the .burno file on the window | same files and settings come back | ☐ |
| 8 | Scan tab on a scratched CD | chart shows C2 where ODC/QPxTool shows C2 | ☐ |
| 9 | Erase a CD-RW / format a BD-RE from the app | confirmation, then the disc is blank / formatted | ☐ |

## M15 — Explorer menu, portable, installer, updates
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | Run the NSIS installer as a normal user (Windows 10 and 11) | installs without admin; Start menu entry; `burno.exe` in the install folder | ☐ |
| 2 | Right-click 3 files in Explorer → Add to BurnO disc | one window, all 3 in the Data list | ☐ |
| 3 | Right-click a folder → Add to BurnO disc while the app is open | added to the open window, window comes to front | ☐ |
| 4 | Right-click an .iso → Burn image with BurnO | Image tab with that file; the .iso default program unchanged | ☐ |
| 5 | Double-click a saved .burno | app opens the project | ☐ |
| 6 | Uninstall | menu entries and .burno association gone | ☐ |
| 7 | Portable zip on a USB stick; run, scan a disc | `burno-data\` created beside the exe; nothing in %LOCALAPPDATA%\io.github.partham20.burno | ☐ |
| 8 | Portable `--register-explorer` then `--unregister-explorer` | menu appears, then disappears | ☐ |
| 9 | Signed build N installed, draft N+1 published | Check for updates offers N+1; install verifies, restarts on N+1 | ☐ |
| 10 | Tamper with the published installer (or .sig) | update refused with a signature error | ☐ |

## M16 — Linux (SG_IO)
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno drives` as a user in the `cdrom`/`optical` group (SATA drive and a USB drive) | both listed as sr0/sr1 with vendor/model and disc | ☐ |
| 2 | same as a user not in the group | clear permission message naming the device | ☐ |
| 3 | `burno info sr0` with a pressed CD, a DVD±R and a BD-R | same report as on Windows for the same disc | ☐ |
| 4 | Burn an ISO to DVD+R with verify | burn and verify OK; `mount` shows the files | ☐ |
| 5 | Burn while the disc of another session is auto-mounted | warning names the mount point; burn still OK or clean error | ☐ |
| 6 | Audio CD (SAO + CD-Text) and a rip with C2 | as on Windows; note any EPERM opcode | ☐ |
| 7 | Desktop app on Linux (WebKitGTK), native drives | drives listed, burn runs with progress | ☐ |
| 8 | Note `/sys/class/block/srN/queue/max_sectors_kb` and burn speed | no transfer-length errors at full speed | ☐ |

## M17 — macOS (IOKit)
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno drives` with a USB DVD/BD writer (Apple SuperDrive too) | listed as cd0 with vendor/model and disc | ☐ |
| 2 | `burno info cd0` with a mounted pressed CD | clear "unmount first" message with the diskutil command; after unmount, full report | ☐ |
| 3 | Burn an ISO to a blank DVD+R with verify | burn and verify OK; disc mounts in Finder afterwards | ☐ |
| 4 | Audio CD SAO + CD-Text, then rip it with C2 | plays in a CD player; rip matches AccurateRip | ☐ |
| 5 | Run while Music.app or Finder burn is using the drive | "in use by another app" | ☐ |
| 6 | Unplug the USB drive during a read | transport error, no hang, app still responsive | ☐ |

## Review fixes (Dec 2026)
Code review against MMC found these; all are covered by simulator tests, none by a real drive yet.
| # | Test | Expected | Result |
|---|---|---|---|
| 1 | `burno burn E: game.cue --incremental` (Mode 1 track with INDEX 00) on a blank CD-R | disc mounts; `burno media` track 1 start = 0; no 150-block shift | ☐ |
| 2 | Audio CD in TAO (`--incremental`), 3 tracks | 2-second gaps only (no 4 s), plays normally | ☐ |
| 3 | Press the eject button during a DVD+R burn | tray stays shut; unlocks after the burn (and after a cancelled one) | ☐ |
| 4 | Audio CD SAO with `--mcn` | drive accepts the cue sheet; `burno media` / another tool shows the MCN | ☐ |
| 5 | `--speed 4` on a blank DVD+R, `--trace` | `B6` accepted; burn runs at ~4x to the end of the disc, not only at the start | ☐ |
| 6 | Two SAO CD burns in a row without power-cycling the drive | second plan starts at LBA 0 | ☐ |
| 7 | DVD-RW quick-formatted (restricted overwrite), burn, read in another drive | readable elsewhere (if not: CLOSE SESSION after the burn is needed, open an issue) | ☐ |
