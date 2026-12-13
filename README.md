# BurnO

Open-source CD/DVD/BD burning suite. Windows first, Linux and macOS later. GPLv3.

The engine talks to the drive directly with SCSI/MMC (Windows SPTI) — no cdrecord, IMAPI or other burn tools.

Status: **M17** (macOS: IOKit SCSITask) on top of M16 (Linux: SG_IO on /dev/srN), M15 (Explorer menu, installer, portable zip, signed auto-update), M14 (desktop app: Tauri window with burn queue, projects, drag and drop), M13 (quality scan: C2 errors, unreadable sectors, read speed curve), M12 (DVD-Video and BD-Video discs, UDF 2.50/2.60), M11 (DVD+R DL layer break, CD overburn, M-DISC, parallel burns on several drives), M10 (NRG, MDS/MDF and CloneCD images: burn, dump, convert), M9 (audio ripping to FLAC/WAV with C2 re-reads and AccurateRip, BIN/CUE dump with sub-channel, disc copy), M8 (audio CDs, CD-Text, BIN/CUE, mixed mode, CD-Extra) and M0–M7 (burn images, files and folders as ISO 9660 + Joliet + UDF, El Torito, multisession, erase, format).
[docs/hw-checklist.md](docs/hw-checklist.md) for what has been verified on real hardware (nothing yet).

Desktop app (Windows 10/11, uses the built-in WebView2):

```
cargo build --release -p burno-gui --features app
target\release\burno-gui.exe          # BURNO_GUI_SOURCE=mock to try it on simulated drives
```

Installer and portable zip: built by `.github/workflows/release.yml` (see docs/milestones/M15.md for the release steps and signing keys).

Linux: same commands; drives are `sr0`, `sr1`, … Your user needs to be in the group that owns `/dev/sr0` (usually `cdrom` or `optical`). The desktop app needs WebKitGTK 4.1 (`libwebkit2gtk-4.1-dev` to build).

macOS: drives are `cd0`, `cd1`, … A disc that macOS has mounted must be unmounted first (`diskutil unmountDisk /dev/diskN`; the error message gives the name). Blank discs need nothing.

Command line:

```
cargo build --release -p burno-cli
burno drives
burno info E:
burno --trace info E: 2> trace.log
burno burn E: photos.iso
burno burn E: "D:\My Photos" --label Holiday
burno mkiso out.iso folder/
burno burn E: more/ --multisession   # adds to the files already on the disc
burno audio E: *.flac --cd-text      # audio CD, titles from the tags
burno rip E: music                   # FLAC rip, offset from AccurateRip, C2 re-reads
burno dump E: disc.cue --sub         # raw BIN/CUE (+ .sub); also .ccd .mds .nrg .iso
burno burn E: disc.nrg               # NRG, MDS, CCD images
burno convert disc.nrg disc.cue      # between cue, ccd, mds, nrg, iso
burno burn E:,F: disc.iso            # same image on two drives at once
burno burn E: big.iso --layer-break 2000000   # DVD+R DL (default: automatic)
burno burn E: Movie --video dvd      # DVD-Video from VIDEO_TS (DL break on a cell boundary)
burno burn E: Film --video bd        # BD-Video from BDMV (UDF 2.50)
burno scan E: --csv scan.csv         # quality scan: C2 (CD), unreadable sectors, speed curve
burno burn E: data --udf 2.50        # UDF 2.50 (or 2.60) for BD data discs
burno copy E: F:                     # disc to disc (one drive: E: E:)
burno burn E: game.cue               # BIN/CUE, any track mix
burno --mock drives          # synthetic drives, any OS
```

Layout: `crates/core` (engine, no OS code) · `crates/image` (images, virtual drive) · `crates/fs` (ISO 9660/Joliet/UDF/El Torito) · `crates/audio` (audio decoding, CUE sheets) · `crates/platform-win` (SPTI) · `crates/cli` (`burno`).
