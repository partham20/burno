# BurnO

Open-source CD/DVD/BD burning suite. Windows first, Linux and macOS later. GPLv3.

The engine talks to the drive directly with SCSI/MMC (Windows SPTI) — no cdrecord, IMAPI or other burn tools.

Status: **M7** (UDF 1.02/2.01 bridge, multisession: add files to an appendable disc) on top of M0–M6 (burn images, files and folders as ISO 9660 + Joliet, El Torito, erase, format).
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
burno --mock drives          # synthetic drives, any OS
```

Layout: `crates/core` (engine, no OS code) · `crates/image` (images, virtual drive) · `crates/fs` (ISO 9660/Joliet/UDF/El Torito) · `crates/platform-win` (SPTI) · `crates/cli` (`burno`).
