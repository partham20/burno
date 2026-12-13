# BurnO — Plan

Open-source optical disc burning suite. Windows first, Linux/macOS later. GPLv3.
The engine talks to the drive with raw SCSI/MMC. No cdrecord, IMAPI or other burn tools.

Status legend used across the repo: **[HW-unverified]** = code exists, not yet run on a real drive.
Nothing in this repo claims a hardware result unless a real-drive checklist entry is ticked with drive model + firmware + media.

---

## 1. Scope (Windows v1, ImgBurn/Nero-class)

| Area | Features |
|---|---|
| Burn | Data CD/DVD/BD (ISO9660+Joliet+UDF), multisession, audio CD (TAO/DAO/SAO, gapless, CD-Text, CUE/BIN), mixed mode / CD-Extra, image burn (ISO, IMG, BIN/CUE, NRG, MDS/MDF), video DVD (VIDEO_TS) / BD (BDMV), El Torito boot, overburn, M-DISC, DL/XL layer break, multi-drive |
| Read | Disc → ISO, BIN/CUE, raw 2352+96 subchannel; audio rip WAV/FLAC/MP3 with AccurateRip + CD-Text; disc copy (direct or via image) |
| Verify | Sector compare vs source, MD5/SHA-256, C1/C2/PI/PO scan where the drive supports it |
| Manage | Erase CD-RW/DVD-RW (quick/full), format DVD+RW / BD-RE / DVD-RAM, drive info, media info (MID, ATIP, TOC/PMA, free space), finalize/close |
| App | Projects, drag-drop, job queue, speed control, BURN-Proof (BUFE), logs with raw CDB/sense dumps, CLI parity, Explorer context menu, portable build, auto-update |

## 2. Architecture

### 2.1 Workspace

```
crates/
  core/          burno-core: transport trait, CDB builders, response parsers, sense/error model,
                 drive façade, recorders, readers, verify, mock drive (no OS code, no unsafe)
  fs/            burno-fs: ISO9660, Joliet, UDF 1.02/2.50/2.60, El Torito builders (streaming)   [M6+]
  image/         burno-image: ISO/IMG/BIN-CUE/NRG/MDS/CCD readers+writers, virtual drive       [M2+]
  audio/         burno-audio: WAV/FLAC/MP3 io, AccurateRip, CD-Text pack codec                  [M8+]
  platform-win/  burno-platform-win: SPTI transport + drive enumeration (only crate with Win32 unsafe)
  cli/           burno (binary): every engine feature, scriptable, JSON output
  gui/           burno-gui: Tauri front-end over the same job API                                [M14]
```
Deviation from the 4-crate brief: `fs`, `image`, `audio` are split out of `core` so core stays small and
testable; they are added at the milestone that needs them. `gui` is created at M14 so CI stays cheap until then.

### 2.2 Traits (core)

```rust
pub enum DataDir<'a> { None, In(&'a mut [u8]), Out(&'a [u8]) }

pub struct ScsiReply { pub status: u8, pub sense: SenseBuf, pub transferred: usize }

/// One open drive. Owned by exactly one thread (Send, not Sync).
pub trait ScsiTransport: Send {
    fn execute(&mut self, cdb: &[u8], data: DataDir<'_>, timeout: Duration)
        -> Result<ScsiReply, TransportError>;
    fn max_transfer(&self) -> usize { 64 * 1024 }
    fn alignment(&self) -> usize { 1 }
}

/// Per-OS drive discovery. Windows: SPTI. Linux: SG_IO. macOS: SCSITaskInterface.
pub trait Platform {
    type Transport: ScsiTransport;
    fn enumerate(&self) -> Result<Vec<DriveId>, TransportError>;
    fn open(&self, id: &DriveId) -> Result<Self::Transport, TransportError>;
}
```
Layers on top of a transport, all generic over `T: ScsiTransport`:
- `LoggingTransport<T>` — hex dump of every CDB, data-out head, status, sense; timing. Feeds the log pane and `--trace`.
- `Drive<T>` — typed MMC commands (`inquiry()`, `get_configuration()`, `read_disc_info()` …) returning parsed structs + `MmcError`.
- `Recorder` (per write strategy) / `Reader` / `Verifier` / `Eraser` — sequences of `Drive` calls.
- `Job` — runs a recorder/reader on its own thread, emits `Event`s (progress, buffer %, log line, state), takes `Cancel`.

### 2.3 Data flow and threading

```
 source thread                 ring buffer                writer thread (owns Drive)
 ─────────────                 ───────────                ──────────────────────────
 fs builder / image reader ──► N × 64 KiB chunks ───────► WRITE(10/12) loop
  (SectorSource trait)          (bounded, default 64 MiB)   READ BUFFER CAPACITY poll
                                                            ├─► Event channel → CLI/GUI
 cancel flag ◄──────────────────────────────────────────────┘
```
- Source never blocks on drive; writer never blocks on disk except when ring empties (reported as "host buffer underrun", drive BUFE keeps the burn alive).
- Write size = largest multiple of the media's write unit (CD 1 sector / DVD 16 / BD 32 sectors) ≤ `max_transfer`.
- Buffers are allocated with the adapter `AlignmentMask` (Windows `STORAGE_ADAPTER_DESCRIPTOR`), page-aligned by default.
- Multi-drive: one `Job` thread per drive; sources can be shared via `Arc` ring fan-out (same image to N drives).

### 2.4 Error model

`MmcError = Transport(io/os) | Check(Sense) | Status(u8) | BadResponse(what) | Unsupported(feature) | Cancelled`.
`Sense { key, asc, ascq, info, progress }` parsed from fixed (70h/71h) and descriptor (72h/73h) formats.
Classification drives retry policy:

| Key | Class | Action |
|---|---|---|
| 0 NO SENSE / 1 RECOVERED | ok | log |
| 2 NOT READY 04/01, 04/07, 04/08 | busy | poll TUR / REQUEST SENSE progress, back-off |
| 2 NOT READY 3A/xx | no medium | surface to user |
| 3 MEDIUM ERROR | media | retry N on read; abort burn, report LBA |
| 4 HARDWARE ERROR | drive | abort |
| 5 ILLEGAL REQUEST 20/00, 24/00, 26/00 | unsupported / our bug | no retry; log CDB |
| 6 UNIT ATTENTION 28/00, 29/xx | changed/reset | re-read state, retry once |
| 7 DATA PROTECT | protected | abort |
| B ABORTED COMMAND | transient | retry |

Each command declares a timeout class (short 30 s / write 120 s / long ops use IMMED + polling).

## 3. MMC command map

Opcodes (MMC-6 / SPC-4): TUR 00, REQUEST SENSE 03, FORMAT UNIT 04, INQUIRY 12, START STOP UNIT 1B,
PREVENT ALLOW 1E, READ FORMAT CAPACITIES 23, READ CAPACITY 25, READ(10) 28, WRITE(10) 2A, VERIFY(10) 2F,
SYNC CACHE 35, READ SUB-CHANNEL 42, READ TOC/PMA/ATIP 43, GET CONFIGURATION 46, GESN 4A,
READ DISC INFO 51, READ TRACK INFO 52, RESERVE TRACK 53, SEND OPC 54, MODE SELECT(10) 55, MODE SENSE(10) 5A,
CLOSE TRACK/SESSION 5B, READ BUFFER CAPACITY 5C, SEND CUE SHEET 5D, BLANK A1, REPORT KEY A4,
READ(12) A8, WRITE(12) AA, GET PERFORMANCE AC, READ DISC STRUCTURE AD, SET STREAMING B6, SET CD SPEED BB,
READ CD BE, SEND DISC STRUCTURE BF.

| Feature | Command flow |
|---|---|
| Drive list / info | enumerate → INQUIRY (std, 96 B) → GET CONFIGURATION RT=0 (profiles 0000h, features) → MODE SENSE 2Ah (legacy caps, speeds) → GET PERFORMANCE type 03h (write speeds) |
| Media info | TUR → GET CONFIGURATION RT=1 F=0 (current profile) → READ DISC INFO → READ TRACK INFO per track → READ TOC fmt 0/2(full)/3(PMA)/4(ATIP)/5(CD-Text) → READ CAPACITY → READ DISC STRUCTURE (DVD fmt 00 phys, 0E pre-pit MID for -R, 11 ADIP MID for +R; BD fmt 00 DI MID) → READ FORMAT CAPACITIES |
| Eject/load/lock | START STOP UNIT LoEj, PREVENT ALLOW; GESN class 4 for media events |
| Speed | SET CD SPEED (CD), SET STREAMING performance descriptor (DVD/BD); confirm via GET PERFORMANCE / MODE SENSE 2Ah |
| CD TAO data | MODE SELECT page 05h {WriteType=1 TAO, TrackMode=4, DBT=8 (Mode1 2048), SessionFmt=00, Multi-session per job, BUFE=1, TestWrite opt} → READ TRACK INFO (invisible track) → NWA → WRITE(10) … → SYNC CACHE → CLOSE TRACK → CLOSE SESSION (or leave open for multisession) |
| CD SAO/DAO (data, audio, mixed, CD-Text) | page 05h {WriteType=2 SAO, DBT per track} → SEND CUE SHEET (CTL/ADR, TNO, INDEX, data form, SCMS, MSF) → WRITE from LBA −150 (pregap, or from lead-in for CD-Text in raw/SAO 96-byte R-W) → SYNC CACHE (lead-out written by drive) |
| CD RAW (BIN/CUE exact, subchannel) | page 05h {WriteType=3 RAW, DBT 1/2/3 (2352+16/96 P-W)} → WRITE from lead-in [needs Feature 002Eh RAW bit] |
| DVD-R/-RW seq | page 05h {WriteType=0 incremental or 2 DAO (SAO)} → RESERVE TRACK (DAO size) → WRITE(10)/(12) ECC-aligned → SYNC CACHE → CLOSE (session/disc) |
| DVD+R / DVD+R DL | (no page 05h) → [DL: SEND DISC STRUCTURE fmt 20h layer boundary] → RESERVE TRACK opt → WRITE → SYNC CACHE → CLOSE TRACK, CLOSE SESSION (func 2 close session / 5/6 finalize) |
| DVD+RW / BD-RE / DVD-RAM (random) | [FORMAT UNIT if unformatted] → WRITE(10) at LBA → SYNC CACHE; DVD+RW: CLOSE func 2 to stop background format |
| BD-R SRM | (POW off) → [RESERVE TRACK] → WRITE seq, 32-sector clusters → SYNC CACHE → CLOSE TRACK → CLOSE SESSION/finalize |
| Layer break | DVD+R DL: SEND DISC STRUCTURE 20h (L0 data zone capacity); DVD-R DL: 21h/22h shifted middle / jump interval; validate ECC-aligned and ≤ L0 max |
| Multisession | READ DISC INFO (last session state, NWA) → READ TRACK INFO NWA → ISO/UDF builder links to prior session (ISO PVD at 16+NWA, imports old tree) |
| Erase | BLANK {type 0 full / 1 minimal / 5 unclose session, IMMED} → poll REQUEST SENSE SKSV progress |
| Format | READ FORMAT CAPACITIES → FORMAT UNIT {DVD+RW type 26h, BD-RE 30h/31h (with/without spare), DVD-RAM 00h, DVD-RW quick 15h, IMMED} → poll |
| Finalize | CLOSE TRACK/SESSION function 2/3 (CD), 5/6 (DVD+R/BD-R finalize) |
| Read data | READ(10)/(12) with retry; CD Mode2/raw via READ CD (sector type, EDC/ECC, C2 flags, subchannel 01/02/04) |
| Audio rip | READ CD sector type CD-DA, C2 pointers (2352+294), raw P-W; read offset from AccurateRip drive DB; overlap re-read for jitter on non-accurate-stream drives |
| Verify | READ(10) compare with source hash per chunk; or VERIFY(10) (drive-side ECC only) |
| Quality scan C1/C2/PI/PO | Vendor-specific only (LiteOn/ASUS/Plextor/Pioneer command sets). Feature-gated per drive; off by default |

### 3.1 Mode page 05h (Write Parameters) fields we set
Byte 2: BUFE(bit 6), LS_V(5), TestWrite(4), WriteType(3:0) · Byte 3: MultiSession(7:6) 00/01/11, FP(5), Copy(4), TrackMode(3:0) ·
Byte 4: DataBlockType 0 raw 2352 / 1 raw+P-Q 16 / 2 raw+P-W packed 96 / 3 raw+P-W raw 96 / 8 Mode1 / 10 Mode2 F1 / 13 Mode2 mixed ·
Byte 5 LinkSize · Byte 7 HostAppCode · Byte 8 SessionFormat 00/10h/20h · 10–13 PacketSize · 14–15 AudioPauseLen · 16–31 MCN · 32–47 ISRC.
Always MODE SENSE first, modify, MODE SELECT with PF=1, then re-read to confirm the drive accepted it.

## 4. Filesystem builders (burno-fs)

All builders are **streaming**: they produce sectors in LBA order from a planned layout, so a 50 GB BD
needs no temp image. Plan phase walks the tree, assigns extents; emit phase reads files into the ring.

| FS | Notes |
|---|---|
| ISO9660 L1/L2/L3 | PVD @16, path tables L+M, dir records sorted, 8.3 mangling (L1) / 31 chars (L2), multi-extent >4 GiB (L3), relocation for depth > 8 |
| Joliet | SVD with escape `%/E` (UCS-2 level 3), 64-char names, own dir tree sharing file extents |
| UDF 1.02 | DVD-Video compatible bridge with ISO; AVDP @256, VDS, LVID, FSD, ICB/FE, single partition |
| UDF 2.50/2.60 | Metadata partition (+mirror) for BD; 2.60 pseudo-overwrite for BD-R/DVD-R SRM; VAT for incremental |
| El Torito | Boot record VD @17, boot catalog (validation entry, default entry, sections), no-emulation + floppy emu, UEFI platform 0xEF entries, boot-info-table patching |
| Video | VIDEO_TS: IFO/BUP/VOB placed contiguous in spec order, UDF 1.02 + ISO bridge, sectors referenced by IFO stay consistent. BDMV: UDF 2.50, /BDMV + /CERTIFICATE |

Validation: round-trip parse with our own reader + external check on CI (`isoinfo -d`, `7z l`, `udfinfo` on Linux runner) — tools used only to *test*, never to burn.

## 5. Images (burno-image)

ISO/IMG (2048), BIN/CUE (2352, mode1/mode2/audio, INDEX/PREGAP/FLAGS/CDTEXTFILE), NRG v1/v2 (footer chunks CUEX/DAOX/ETNF/SINF/CDTX), MDS/MDF (session/track blocks, subchannel), CCD/IMG/SUB.
`VirtualDrive` implements `ScsiTransport` backed by an image file + profile: answers the MMC subset used by the recorders and records every WRITE. This is the main end-to-end test vehicle for burn logic.

## 6. Risks and drive/media quirks

- **Windows**: Explorer/AutoPlay and the IMAPI service poll drives — take `IOCTL_CDROM_EXCLUSIVE_ACCESS` (lock with caller name) during burns; `FSCTL_LOCK_VOLUME`+`DISMOUNT` before writing a mounted disc. SPTI needs the handle opened GENERIC_READ|GENERIC_WRITE; may need admin on some systems [HW-unverified].
- `MaximumTransferLength` can be 64 KiB or less on USB bridges; some bridges cap CDB at 12 bytes, drop sense, or mistranslate long timeouts.
- Firmware lies: wrong current profile after media change, advertised speeds not honoured, GET PERFORMANCE empty. Always cross-check with MODE SENSE 2Ah and measure actual rate.
- Write alignment: DVD 16-sector ECC blocks, BD 32-sector clusters; final partial block must be padded. DVD+R needs explicit closing or it stays appendable.
- Long ops (BLANK, FORMAT, CLOSE, SYNC CACHE on BD): use IMMED, poll; never a 60-min blocking IOCTL.
- CD-Text write support varies (Feature 002Dh/002Eh CD-Text bits); raw write (DBT 1–3) support varies.
- Layer break: must be ≤ L0 capacity, ECC aligned, for DVD-Video on a cell boundary; DVD-R DL support is rare.
- Overburn: only beyond ATIP lead-out where drive allows; risk of unreadable disc — opt-in with explicit warning.
- M-DISC: detected by MID (e.g. MILLENNIATA); needs drive support; just a write strategy hint.
- Audio rip: read offset per drive model, cache defeat, C2 reliability differs; AccurateRip DB lookups need network.
- C1/C2/PI/PO: no standard command; vendor commands can brick drives if wrong — limited to known-good drive list.
- MP3 encoding: LAME (LGPL) via bindings is GPL-compatible; patents expired. FLAC via pure-Rust encoder.

## 7. Milestones (smallest first)

Each milestone = one PR with: spec section, MMC flow, error handling, mock-drive unit tests, real-drive checklist, list of HW-unverified items.

| # | Content | Done when |
|---|---|---|
| **M0** | Workspace, `ScsiTransport`, sense/error model, `LoggingTransport`, mock drive, SPTI transport, drive enumeration, TEST UNIT READY, INQUIRY, GET CONFIGURATION (profiles + feature list); CLI `drives`, `info`, `--trace`, `--mock` | lists drives + profiles on real Windows drive |
| M1 | Media info: READ DISC INFO, TRACK INFO, TOC/PMA/ATIP, CAPACITY, FORMAT CAPACITIES, DISC STRUCTURE (MID), GET PERFORMANCE, MODE SENSE 2Ah; eject/load/lock; GESN | `media` matches known discs |
| M2 | `burno-image` ISO/IMG + `VirtualDrive`; read path READ(10/12) disc → ISO with retries; speed control; ring buffer + Job/Event/Cancel; verify (compare + SHA-256/MD5) | rip DVD/BD/CD-mode1 to ISO bit-exact |
| M3 | Burn ISO: DVD-R/-RW seq (DAO), DVD+R, BD-R (SRM), DVD+RW/BD-RE overwrite; test write; BUFE; buffer monitor; close/finalize | burn + verify on each media class |
| M4 | CD data: TAO + SAO from ISO, multisession append, close/finalize choices | CD-R burn + 2nd session |
| M5 | Erase/format: BLANK CD-RW/DVD-RW, FORMAT DVD+RW/BD-RE/DVD-RAM, progress | |
| M6 | `burno-fs` ISO9660 + Joliet streaming builder, El Torito; burn from file list | boots a Linux ISO built from folder |
| M7 | UDF 1.02/2.50/2.60, ISO+UDF bridge, multisession FS import | |
| M8 | `burno-audio`: WAV/FLAC/MP3 decode, audio CD DAO/SAO (gapless, pregaps, ISRC/MCN), CD-Text, TAO audio, BIN/CUE burn, mixed mode, CD-Extra, RAW mode | |
| M9 | Read side: audio rip (offset, C2, AccurateRip), CD-Text read, BIN/CUE + raw subchannel dump, disc copy | AR match on known CD |
| M10 | Images: NRG, MDS/MDF, CCD; image conversion | |
| M11 | DL/XL layer break, overburn, M-DISC, multi-drive parallel burns | |
| M12 | Video DVD / BD folder compile | plays in standalone player |
| M13 | Quality scan (vendor commands, allow-listed drives) | |
| M14 | GUI (Tauri): projects (.burno JSON), drag-drop, queue, speed picker, log pane | |
| M15 | Explorer context menu, portable build, auto-update (signed GitHub releases), installer | |
| M16+ | Linux SG_IO platform crate, then macOS | |

## 8. Test strategy

1. **Unit (mock drive)** — `core::mock::MockDrive` implements `ScsiTransport` with scripted handlers per opcode, canned responses captured from real drives (stored under `tests/captures/` with drive model/fw), and sense injection (NOT READY, UNIT ATTENTION, MEDIUM ERROR mid-burn). Asserts the exact CDB sequence a feature emits.
2. **Virtual drive (image-file)** — `VirtualDrive` emulates a writable profile; full burn jobs run end-to-end on CI and the written image is checked byte-for-byte + parsed by FS readers.
3. **Parser fuzzing** — `cargo fuzz` on every response parser (truncated / lying length fields).
4. **CI** — Linux: test all non-OS crates. Windows: build + test incl. platform-win (no drive on runner, so SPTI is compile-only there).
5. **Real hardware** — per-milestone checklist in `docs/hw-checklist.md`; each tick records drive vendor/model/firmware, connection (SATA/USB bridge), media MID, result, log file. No result is claimed without a tick.
