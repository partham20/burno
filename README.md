# BurnO

Open-source CD/DVD/BD burning suite. Windows first, Linux and macOS later. GPLv3.

The engine talks to the drive directly with SCSI/MMC (Windows SPTI) — no cdrecord, IMAPI or other burn tools.

Status: **M11** (DVD+R DL layer break, CD overburn, M-DISC, parallel burns on several drives) on top of M10 (NRG, MDS/MDF and CloneCD images: burn, dump, convert), M9 (audio ripping to FLAC/WAV with C2 re-reads and AccurateRip, BIN/CUE dump with sub-channel, disc copy), M8 (audio CDs, CD-Text, BIN/CUE, mixed mode, CD-Extra) and M0–M7 (burn images, files and folders as ISO 9660 + Joliet + UDF, El Torito, multisession, erase, format).
[docs/hw-checklist.md](docs/hw-checklist.md) for what has been verified on real hardware (nothing yet).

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
burno copy E: F:                     # disc to disc (one drive: E: E:)
burno burn E: game.cue               # BIN/CUE, any track mix
burno --mock drives          # synthetic drives, any OS
```

Layout: `crates/core` (engine, no OS code) · `crates/image` (images, virtual drive) · `crates/fs` (ISO 9660/Joliet/UDF/El Torito) · `crates/audio` (audio decoding, CUE sheets) · `crates/platform-win` (SPTI) · `crates/cli` (`burno`).
