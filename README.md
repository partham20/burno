# BurnO

Open-source CD/DVD/BD burning suite. Windows first, Linux and macOS later. GPLv3.

The engine talks to the drive directly with SCSI/MMC (Windows SPTI) — no cdrecord, IMAPI or other burn tools.

Status: **M4** (burn ISO/UDF images to CD-R/RW (SAO/TAO, multisession), DVD±R/RW, DVD+R DL, BD-R/RE; test write) on top of M0–M3.
[docs/hw-checklist.md](docs/hw-checklist.md) for what has been verified on real hardware (nothing yet).

```
cargo build --release -p burno-cli
burno drives
burno info E:
burno --trace info E: 2> trace.log
burno --mock drives          # synthetic drives, any OS
```

Layout: `crates/core` (engine, no OS code) · `crates/platform-win` (SPTI) · `crates/cli` (`burno`).
