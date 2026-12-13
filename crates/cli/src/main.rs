//! `burno` command-line interface.

mod media;
mod ops;
mod rip;

use burno_core::config::{feature_name, interface_name, profile_name, Rt};
use burno_core::logging::LoggingTransport;
use burno_core::sim::SimPlatform;
use burno_core::{Drive, DriveId, MmcError, Platform};
use clap::{Parser, Subcommand};
use std::error::Error;
use std::io::Write;
use std::process::ExitCode;

type Res<T = ()> = Result<T, Box<dyn Error>>;

#[derive(Parser)]
#[command(name = "burno", version, about = "BurnO optical disc burner")]
struct Cli {
    /// Log every SCSI command (CDB, data, status, sense) to stderr
    #[arg(long, global = true)]
    trace: bool,
    /// Use built-in synthetic drives instead of real hardware
    #[arg(long, global = true)]
    mock: bool,
    /// Virtual drive backed by a file: `image.iso` (pressed disc) or `MEDIA:out.img` for a
    /// blank disc (cd-r, cd-rw, dvd-r, dvd-rw, dvd+r, dvd+r-dl, dvd+rw, bd-r, bd-re). Repeatable.
    #[arg(long = "virtual", global = true, value_name = "SPEC")]
    virt: Vec<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List optical drives
    Drives,
    /// Show drive identity, profiles and features
    Info {
        /// Drive letter (E or E:), index from `burno drives`, or OS path
        drive: String,
    },
    /// Show the loaded disc: type, status, tracks, TOC, capacity, media ID, speeds
    Media { drive: String },
    /// Open the tray
    Eject { drive: String },
    /// Close the tray
    Load { drive: String },
    /// Prevent the tray from being opened by its button
    Lock { drive: String },
    /// Allow the tray to be opened again
    Unlock { drive: String },
    /// Copy the disc's data area to an ISO image
    Read {
        drive: String,
        /// Output image file
        out: std::path::PathBuf,
        /// Read speed in x (default: maximum)
        #[arg(long)]
        speed: Option<f64>,
        /// Per-block retries after a read error
        #[arg(long, default_value_t = 3)]
        retries: u8,
        /// Zero-fill unreadable blocks instead of stopping
        #[arg(long)]
        skip_errors: bool,
    },
    /// Compare the disc with an image, sector by sector
    Verify { drive: String, image: std::path::PathBuf },
    /// Quality scan: read the whole disc once; C2 errors (CD), unreadable sectors and read speed
    Scan {
        drive: String,
        /// Write per-sample results as CSV
        #[arg(long)]
        csv: Option<std::path::PathBuf>,
        /// Read speed in x (default: maximum)
        #[arg(long)]
        speed: Option<f64>,
        /// CD: don't ask for C2 error pointers
        #[arg(long)]
        no_c2: bool,
    },
    /// MD5 and SHA-256 of a disc's data area or of an image file
    Hash {
        /// Drive, or path to an image file
        target: String,
    },
    /// Write an ISO/UDF image to a CD, DVD or BD
    /// Burn an image file, or files and folders (built into ISO 9660 + Joliet on the fly)
    Burn {
        /// Drive, or several separated by commas to burn the same data on each in parallel
        drive: String,
        /// One .iso/.img file, or any number of files and folders
        #[arg(required = true)]
        paths: Vec<std::path::PathBuf>,
        #[command(flatten)]
        fs: FsArgs,
        /// Write speed in x (default: maximum)
        #[arg(long)]
        speed: Option<f64>,
        /// Simulate: laser off, nothing recorded (CD-R/RW, DVD-R/-RW)
        #[arg(long)]
        test: bool,
        /// Leave the disc appendable instead of finalizing it
        #[arg(long)]
        multisession: bool,
        /// Skip reading the disc back after writing
        #[arg(long)]
        no_verify: bool,
        /// Turn off buffer underrun protection
        #[arg(long)]
        no_bufe: bool,
        /// Skip SEND OPC power calibration
        #[arg(long)]
        no_opc: bool,
        /// Blank CD or DVD-R/-RW: Track-At-Once / incremental instead of SAO / DAO
        #[arg(long)]
        incremental: bool,
        /// DVD+R DL: blocks on layer 0 (multiple of 16; default: middle when the image is larger than L0)
        #[arg(long)]
        layer_break: Option<u32>,
        /// CD (SAO): allow up to 2 minutes past the disc's rated capacity
        #[arg(long)]
        overburn: bool,
        /// Show what would be written and stop
        #[arg(long)]
        dry_run: bool,
    },
    /// Burn an audio CD from WAV, FLAC, MP3 or Ogg files (one track each)
    Audio {
        drive: String,
        #[arg(required = true)]
        files: Vec<std::path::PathBuf>,
        #[command(flatten)]
        cd: CdArgs,
        /// Seconds of silence between tracks
        #[arg(long, default_value_t = 2.0)]
        gap: f64,
        /// Write CD-Text from the files' tags (title, artist, album)
        #[arg(long)]
        cd_text: bool,
        /// Album title for CD-Text (implies --cd-text)
        #[arg(long)]
        title: Option<String>,
        /// Album artist for CD-Text (implies --cd-text)
        #[arg(long)]
        performer: Option<String>,
        /// Media Catalog Number (13 digits)
        #[arg(long)]
        mcn: Option<String>,
    },
    /// Rip audio tracks to WAV or FLAC with read-offset correction, C2 re-reads and AccurateRip
    Rip {
        drive: String,
        /// Output folder
        dir: std::path::PathBuf,
        /// wav or flac
        #[arg(long, default_value = "flac")]
        format: String,
        /// Drive read offset in samples, or `auto` (AccurateRip drive list)
        #[arg(long, default_value = "auto", allow_hyphen_values = true)]
        offset: String,
        /// Tracks to rip, e.g. 1,3,5 (default: all audio tracks)
        #[arg(long, value_delimiter = ',')]
        tracks: Vec<u8>,
        /// Do not ask for C2 error pointers
        #[arg(long)]
        no_c2: bool,
        /// Re-reads per sector while C2 errors persist
        #[arg(long, default_value_t = 8)]
        retries: u8,
        /// Skip the AccurateRip online check
        #[arg(long)]
        no_accuraterip: bool,
        /// Read speed in x (default: maximum)
        #[arg(long)]
        speed: Option<f64>,
    },
    /// Dump a CD's first session (raw 2352-byte sectors) as BIN/CUE, CloneCD, MDS/MDF, NRG or ISO
    Dump {
        drive: String,
        /// Output image: .cue (+ .bin/.sub), .ccd (+ .img/.sub), .mds (+ .mdf), .nrg or .iso
        image: std::path::PathBuf,
        /// Also save raw P-W sub-channel
        #[arg(long)]
        sub: bool,
        #[arg(long, default_value_t = 3)]
        retries: u8,
        /// Zero-fill unreadable sectors instead of stopping
        #[arg(long)]
        skip_errors: bool,
    },
    /// Convert a CD image between BIN/CUE, CloneCD (.ccd), MDS/MDF, NRG and ISO
    Convert {
        input: std::path::PathBuf,
        /// Output; the format follows the extension
        output: std::path::PathBuf,
        /// Leave sub-channel data out
        #[arg(long)]
        no_sub: bool,
    },
    /// Copy a disc to a blank one (same drive or another) through a temporary image
    Copy {
        /// Source drive
        from: String,
        /// Destination drive (may be the same)
        to: String,
        #[command(flatten)]
        cd: CdArgs,
        /// Keep the image at this path (without extension) instead of a temporary file
        #[arg(long)]
        keep_image: Option<std::path::PathBuf>,
    },
    /// Build an ISO 9660 + Joliet image from files and folders
    Mkiso {
        out: std::path::PathBuf,
        #[arg(required = true)]
        paths: Vec<std::path::PathBuf>,
        #[command(flatten)]
        fs: FsArgs,
    },
    /// Erase a CD-RW or DVD-RW (quick by default)
    Erase {
        drive: String,
        /// Blank the whole disc (slow)
        #[arg(long)]
        full: bool,
    },
    /// Format a DVD+RW, DVD-RW (restricted overwrite), DVD-RAM or BD-RE
    Format {
        drive: String,
        /// Full format / certification (slow)
        #[arg(long)]
        full: bool,
    },
    /// Set the drive's read and write speed
    Speed {
        drive: String,
        /// Speed in x, or `max`
        speed: String,
    },
}

/// Options shared by the CD track burns (`audio`, `burn x.cue`).
#[derive(clap::Args, Debug, Clone, Default)]
pub struct CdArgs {
    /// Write speed in x (default: maximum)
    #[arg(long)]
    pub speed: Option<f64>,
    /// Simulate: laser off, nothing recorded
    #[arg(long)]
    pub test: bool,
    /// Leave the disc appendable (e.g. CD-Extra: audio now, data session later)
    #[arg(long)]
    pub multisession: bool,
    /// Track-At-Once instead of Session-At-Once (no CD-Text; drive-made gaps)
    #[arg(long)]
    pub tao: bool,
    /// Skip SEND OPC power calibration
    #[arg(long)]
    pub no_opc: bool,
    /// Turn off buffer underrun protection
    #[arg(long)]
    pub no_bufe: bool,
    /// Show the track layout and stop
    #[arg(long)]
    pub dry_run: bool,
    /// Verify audio tracks too, reading with this combined read+write offset (samples)
    #[arg(long, allow_hyphen_values = true)]
    pub verify_offset: Option<i32>,
    /// Allow up to 2 minutes past the disc's rated capacity (SAO only)
    #[arg(long)]
    pub overburn: bool,
}

impl CdArgs {
    fn options(&self, verify: bool) -> burno_core::burn::BurnOptions {
        burno_core::burn::BurnOptions {
            speed_x: self.speed,
            test: self.test,
            verify,
            finalize: !self.multisession,
            bufe: !self.no_bufe,
            opc: !self.no_opc,
            incremental: self.tao,
            audio_offset: self.verify_offset,
            layer_break: None,
            overburn: self.overburn,
            layer_break_candidates: Vec::new(),
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let level = if cli.trace { log::LevelFilter::Trace } else { log::LevelFilter::Warn };
    env_logger::Builder::new().filter_level(level).format_timestamp_millis().init();
    let mut out = std::io::stdout().lock();
    ops::install_ctrlc();
    let r = if cli.mock {
        run(&SimPlatform::default(), &cli.cmd, &mut out)
    } else if !cli.virt.is_empty() {
        let specs: Vec<_> = cli.virt.iter().map(|s| burno_image::VirtualSpec::parse(s)).collect();
        burno_image::VirtualPlatform::new(&specs).map_err(|e| e.into()).and_then(|p| run(&p, &cli.cmd, &mut out))
    } else {
        native(&cli.cmd, &mut out)
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn native(cmd: &Cmd, out: &mut dyn Write) -> Res {
    run(&burno_platform_win::WinPlatform, cmd, out)
}

#[cfg(not(windows))]
fn native(_: &Cmd, _: &mut dyn Write) -> Res {
    Err("no native drive access on this OS yet (Windows only for now); try --mock".into())
}

fn run<P: Platform>(p: &P, cmd: &Cmd, out: &mut dyn Write) -> Res
where
    P::Transport: 'static,
{
    match cmd {
        Cmd::Drives => drives(p, out),
        Cmd::Info { drive } => info(p, &resolve(p, drive)?, out),
        Cmd::Media { drive } => media::media(&mut open(p, &resolve(p, drive)?)?, out),
        Cmd::Eject { drive } => Ok(open(p, &resolve(p, drive)?)?.eject()?),
        Cmd::Load { drive } => Ok(open(p, &resolve(p, drive)?)?.load()?),
        Cmd::Lock { drive } => Ok(open(p, &resolve(p, drive)?)?.lock(true)?),
        Cmd::Unlock { drive } => Ok(open(p, &resolve(p, drive)?)?.lock(false)?),
        Cmd::Read { drive, out: path, speed, retries, skip_errors } => {
            let o = burno_core::read::ReadOptions { retries: *retries, skip_errors: *skip_errors, speed_x: *speed };
            ops::read(open(p, &resolve(p, drive)?)?, path, o, out)
        }
        Cmd::Rip { drive, dir, format, offset, tracks, no_c2, retries, no_accuraterip, speed } => {
            let format = burno_audio::encode::Format::parse(format).ok_or("--format must be wav or flac")?;
            let offset = match offset.as_str() {
                "auto" => None,
                o => Some(o.parse::<i32>().map_err(|_| "--offset must be a number of samples or auto")?),
            };
            let a = rip::RipArgs {
                format,
                offset,
                tracks: tracks.clone(),
                c2: !no_c2,
                retries: *retries,
                accuraterip: !no_accuraterip,
                speed: *speed,
            };
            rip::rip(open(p, &resolve(p, drive)?)?, dir, a, out)
        }
        Cmd::Dump { drive, image, sub, retries, skip_errors } => {
            rip::dump(open(p, &resolve(p, drive)?)?, image, *sub, *retries, *skip_errors, out)
        }
        Cmd::Convert { input, output, no_sub } => rip::convert(input, output, !no_sub, out),
        Cmd::Copy { from, to, cd, keep_image } => rip::copy(p, from, to, cd, keep_image.as_deref(), out),
        Cmd::Verify { drive, image } => ops::verify(open(p, &resolve(p, drive)?)?, image, out),
        Cmd::Scan { drive, csv, speed, no_c2 } => {
            let o = burno_core::scan::ScanOptions { speed_x: *speed, no_c2: *no_c2 };
            ops::scan(open(p, &resolve(p, drive)?)?, o, csv.as_deref(), out)
        }
        Cmd::Hash { target } => {
            let path = std::path::Path::new(target);
            if path.is_file() {
                ops::hash_file(path, out)
            } else {
                ops::hash_disc(open(p, &resolve(p, target)?)?, out)
            }
        }
        Cmd::Burn {
            drive,
            paths,
            fs,
            speed,
            test,
            multisession,
            no_verify,
            no_bufe,
            no_opc,
            incremental,
            layer_break,
            overburn,
            dry_run,
        } => {
            let o = burno_core::burn::BurnOptions {
                speed_x: *speed,
                test: *test,
                verify: !no_verify,
                finalize: !multisession,
                bufe: !no_bufe,
                opc: !no_opc,
                incremental: *incremental,
                audio_offset: None,
                layer_break: *layer_break,
                overburn: *overburn,
                layer_break_candidates: Vec::new(),
            };
            if drive.contains(',') {
                let ds = drive
                    .split(',')
                    .map(|n| -> Res<_> {
                        let id = resolve(p, n.trim())?;
                        Ok((id.name.clone(), open(p, &id)?))
                    })
                    .collect::<Res<Vec<_>>>()?;
                return ops::burn_many(ds, paths, fs, o, *dry_run, out);
            }
            ops::burn(open(p, &resolve(p, drive)?)?, paths, fs, o, *dry_run, out)
        }
        Cmd::Audio { drive, files, cd, gap, cd_text, title, performer, mcn } => {
            let a = ops::AudioArgs {
                gap: *gap,
                cd_text: *cd_text || title.is_some() || performer.is_some(),
                title: title.clone(),
                performer: performer.clone(),
                mcn: mcn.clone(),
            };
            ops::audio(open(p, &resolve(p, drive)?)?, files, &a, cd, out)
        }
        Cmd::Mkiso { out: path, paths, fs } => ops::mkiso(path, paths, fs, out),
        Cmd::Erase { drive, full } => ops::erase(open(p, &resolve(p, drive)?)?, *full, out),
        Cmd::Format { drive, full } => ops::format(open(p, &resolve(p, drive)?)?, *full, out),
        Cmd::Speed { drive, speed } => {
            let x = if speed.eq_ignore_ascii_case("max") { None } else { Some(speed.trim_end_matches('x').parse()?) };
            let mut d = open(p, &resolve(p, drive)?)?;
            let prof = d.current_profile()?;
            d.set_speed(prof, x, x)?;
            Ok(())
        }
    }
}

/// File-system options for burning files and folders.
#[derive(clap::Args, Debug, Clone, Default)]
pub(crate) struct FsArgs {
    /// Volume label (default: name of the single folder given, else BURNO)
    #[arg(long)]
    label: Option<String>,
    /// BIOS El Torito boot image, path inside the disc (e.g. isolinux/isolinux.bin)
    #[arg(long)]
    boot: Option<String>,
    /// Patch an isolinux boot info table into the BIOS boot image
    #[arg(long, requires = "boot")]
    boot_info_table: bool,
    /// 512-byte sectors loaded by the BIOS (no emulation)
    #[arg(long, default_value_t = 4, requires = "boot")]
    boot_load_size: u16,
    /// UEFI El Torito boot image (FAT image), path inside the disc (e.g. boot/efiboot.img)
    #[arg(long)]
    efi: Option<String>,
    /// Primary ISO 9660 names only (no Joliet long names)
    #[arg(long)]
    no_joliet: bool,
    /// Add a UDF bridge (1.02 default, 2.01, 2.50 or 2.60); on automatically for files of 4 GiB
    /// and more
    #[arg(long, num_args = 0..=1, default_missing_value = "1.02", value_name = "REV")]
    udf: Option<String>,
    /// Video disc layout: dvd (VIDEO_TS, UDF 1.02, layer break on a cell boundary) or bd (BDMV,
    /// UDF 2.50)
    #[arg(long, value_parser = ["dvd", "bd"])]
    video: Option<String>,
    /// On an appendable disc, do not carry the previous session's files into the new one
    #[arg(long)]
    no_import: bool,
    /// Put the contents of a single folder at the disc root (default) or the folder itself
    #[arg(long)]
    keep_folder: bool,
}

pub(crate) fn open<P: Platform>(p: &P, id: &DriveId) -> Result<Drive<LoggingTransport<P::Transport>>, MmcError> {
    Ok(Drive::new(LoggingTransport::new(p.open(id)?, id.name.clone())))
}

pub(crate) fn medium(p: u16) -> String {
    if p == 0 {
        "none".into()
    } else {
        format!("{} ({p:04X}h)", profile_name(p))
    }
}

fn drives<P: Platform>(p: &P, out: &mut dyn Write) -> Res {
    let ids = p.enumerate()?;
    if ids.is_empty() {
        writeln!(out, "no optical drives found")?;
        return Ok(());
    }
    for (i, id) in ids.iter().enumerate() {
        let r = open(p, id).and_then(|mut d| Ok((d.inquiry()?, d.current_profile()?)));
        match r {
            Ok((inq, prof)) => writeln!(
                out,
                "{i}  {:<6} {:<8} {:<16} {:<4}  medium: {}",
                id.name,
                inq.vendor,
                inq.product,
                inq.revision,
                medium(prof)
            )?,
            Err(e) => writeln!(out, "{i}  {:<6} error: {e}", id.name)?,
        }
    }
    Ok(())
}

/// Accept `E`, `e:`, `E:\`, an index, or the exact OS path.
pub(crate) fn resolve<P: Platform>(p: &P, s: &str) -> Res<DriveId> {
    let ids = p.enumerate()?;
    if let Ok(i) = s.parse::<usize>() {
        return ids.get(i).cloned().ok_or_else(|| format!("no drive with index {i} (see `burno drives`)").into());
    }
    let t = s.trim_end_matches(['\\', '/']);
    let name = if t.len() == 1 { format!("{t}:") } else { t.to_string() };
    ids.into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(&name) || d.path.eq_ignore_ascii_case(s))
        .ok_or_else(|| format!("drive '{s}' not found (see `burno drives`)").into())
}

fn info<P: Platform>(p: &P, id: &DriveId, out: &mut dyn Write) -> Res {
    let mut d = open(p, id)?;
    let inq = d.inquiry()?;
    writeln!(out, "Drive      {}  ({})", id.name, id.path)?;
    writeln!(out, "Vendor     {}", inq.vendor)?;
    writeln!(out, "Product    {}", inq.product)?;
    writeln!(out, "Revision   {}", inq.revision)?;
    if !inq.vendor_specific.is_empty() {
        writeln!(out, "Vendor data {}", inq.vendor_specific)?;
    }
    if !inq.is_mmc() {
        writeln!(out, "warning: peripheral type {:02X}h is not an MMC (CD/DVD/BD) device", inq.device_type)?;
    }
    let cfg = d.get_configuration(Rt::All, 0)?;
    if let Some(i) = cfg.physical_interface() {
        writeln!(out, "Interface  {}", interface_name(i))?;
    }
    if let Some(sn) = cfg.drive_serial() {
        writeln!(out, "Serial     {sn}")?;
    }
    writeln!(out, "Medium     {}", medium(cfg.current_profile))?;
    match d.test_unit_ready() {
        Ok(()) => writeln!(out, "Ready      yes")?,
        Err(e) => writeln!(out, "Ready      no ({e})")?,
    }
    writeln!(out, "\nProfiles (* = current):")?;
    for pe in cfg.profiles() {
        writeln!(out, "  {} {:04X}h  {}", if pe.current { '*' } else { ' ' }, pe.profile, profile_name(pe.profile))?;
    }
    writeln!(out, "\nFeatures (* = current):")?;
    for f in &cfg.features {
        writeln!(
            out,
            "  {} {:04X}h v{}  {}",
            if f.current { '*' } else { ' ' },
            f.code,
            f.version,
            feature_name(f.code)
        )?;
    }
    if cfg.truncated {
        writeln!(out, "  (truncated: drive reports {} bytes)", cfg.total_len)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_str(cmd: Cmd) -> String {
        let mut v = Vec::new();
        run(&SimPlatform::default(), &cmd, &mut v).unwrap();
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn drives_lists_mock() {
        let s = run_str(Cmd::Drives);
        assert!(s.contains("MOCK0  BURNO    MOCK BD-RE"), "{s}");
        assert!(s.contains("medium: BD-R SRM (0041h)"), "{s}");
        assert!(s.contains("MOCK1") && s.contains("medium: none"), "{s}");
    }

    #[test]
    fn info_mock() {
        let s = run_str(Cmd::Info { drive: "0".into() });
        assert!(s.contains("Interface  Serial ATAPI"), "{s}");
        assert!(s.contains("Serial     MOCKSN0001"), "{s}");
        assert!(s.contains("Ready      yes"), "{s}");
        assert!(s.contains("* 0041h  BD-R SRM"), "{s}");
        assert!(s.contains("* 0041h v1  BD Write"), "{s}");
        let s = run_str(Cmd::Info { drive: "mock1".into() });
        assert!(s.contains("Ready      no (NOT READY 3A/01"), "{s}");
    }

    #[test]
    fn media_mock() {
        let s = run_str(Cmd::Media { drive: "3".into() });
        assert!(s.contains("Medium     DVD+R (001Bh)"), "{s}");
        assert!(s.contains("Status     empty"), "{s}");
        assert!(s.contains("Media ID   MKM/003 rev 0"), "{s}");
        assert!(s.contains("Free       2295104 blocks (4.70 GB)"), "{s}");
        assert!(s.contains("Speeds     16x 8x 4x 2.4x"), "{s}");
        let s = run_str(Cmd::Media { drive: "2".into() });
        assert!(s.contains("Status     finalized"), "{s}");
        assert!(s.contains("   2  1  audio"), "{s}");
        assert!(s.contains("lead-out at 30000"), "{s}");
        let mut v = Vec::new();
        assert!(run(&SimPlatform::default(), &Cmd::Media { drive: "1".into() }, &mut v).is_err());
    }

    #[test]
    fn tray_cmds() {
        for c in [Cmd::Eject { drive: "0".into() }, Cmd::Load { drive: "0".into() }, Cmd::Lock { drive: "0".into() }] {
            run_str(c);
        }
    }

    #[test]
    fn read_verify_hash_virtual() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.iso");
        let img: Vec<u8> = (0..500 * 2048u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &img).unwrap();
        let vp = burno_image::VirtualPlatform::new(&[burno_image::VirtualSpec::Rom(src.clone())]).unwrap();
        let go = |cmd: Cmd| {
            let mut v = Vec::new();
            run(&vp, &cmd, &mut v).unwrap();
            String::from_utf8(v).unwrap()
        };
        let dst = dir.join("copy.iso");
        let s = go(Cmd::Read { drive: "0".into(), out: dst.clone(), speed: Some(8.0), retries: 1, skip_errors: false });
        assert!(s.contains("Read       500 blocks"), "{s}");
        assert_eq!(std::fs::read(&dst).unwrap(), img);
        let s2 = go(Cmd::Verify { drive: "VIRT0".into(), image: src.clone() });
        assert!(s2.contains("Verify     OK"), "{s2}");
        let h1 = go(Cmd::Hash { target: src.to_str().unwrap().into() });
        let h2 = go(Cmd::Hash { target: "0".into() });
        let sha = |s: &str| s.lines().find(|l| l.starts_with("SHA-256")).unwrap().to_string();
        assert_eq!(sha(&h1), sha(&h2));
        assert!(s.contains(&sha(&h1)));
        go(Cmd::Speed { drive: "0".into(), speed: "max".into() });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scan_cd_and_csv() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m13-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("scan.csv");
        let s = run_str(Cmd::Scan { drive: "2".into(), csv: Some(csv.clone()), speed: Some(8.0), no_c2: false });
        assert!(s.contains("Scan       CD-ROM, LBA 0 to 30000"), "{s}");
        assert!(s.contains("C2         0 bytes in 0 sectors (max 0 sectors/s)"), "{s}");
        assert!(s.contains("Unreadable 0 sectors"), "{s}");
        assert!(s.contains("Result     GOOD"), "{s}");
        let c = std::fs::read_to_string(&csv).unwrap();
        assert_eq!(c.lines().count(), 401);
        let s = run_str(Cmd::Scan { drive: "2".into(), csv: None, speed: None, no_c2: true });
        assert!(s.contains("C2         not read"), "{s}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn multisession_folders_and_udf() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m7-{}", std::process::id()));
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("one.txt"), b"first").unwrap();
        std::fs::write(b.join("two.txt"), b"second").unwrap();
        let disc = dir.join("dvd.img");
        let spec = burno_image::VirtualSpec::parse(&format!("dvd+r:{}", disc.display()));
        let vp = burno_image::VirtualPlatform::new(&[spec]).unwrap();
        let burn = |src: &std::path::Path, fs: FsArgs, multisession: bool| {
            let mut v = Vec::new();
            let c = Cmd::Burn {
                drive: "0".into(),
                paths: vec![src.to_path_buf()],
                fs,
                speed: None,
                test: false,
                multisession,
                no_verify: false,
                no_bufe: false,
                no_opc: false,
                incremental: false,
                layer_break: None,
                overburn: false,
                dry_run: false,
            };
            run(&vp, &c, &mut v).map(|_| String::from_utf8(v).unwrap())
        };
        let s = burn(&a, FsArgs { udf: Some("1.02".into()), ..Default::default() }, true);
        assert!(s.unwrap_err().to_string().contains("UDF cannot be added"));
        let s = burn(&a, FsArgs::default(), true).unwrap();
        assert!(s.contains("Verify     OK") && !s.contains("Import"), "{s}");
        let s = burn(&b, FsArgs::default(), true).unwrap();
        assert!(s.contains("Import     1 files from the session at LBA 0") && s.contains("Verify     OK"), "{s}");
        let nwa: u32 =
            s.split("new session at LBA ").nth(1).unwrap().split_whitespace().next().unwrap().parse().unwrap();
        assert!(nwa > 0);
        drop(vp);
        let mut f = std::fs::File::open(&disc).unwrap();
        let vol = burno_fs::reader::open_at(&mut f, nwa, true).unwrap();
        assert_eq!(vol.volume_id, "A");
        let all = burno_fs::reader::walk(&mut f, &vol).unwrap();
        for (p, want) in [("one.txt", &b"first"[..]), ("two.txt", &b"second"[..])] {
            let e = all.iter().find(|e| e.path == p).unwrap();
            assert_eq!(burno_fs::reader::read_file(&mut f, e).unwrap(), want);
        }

        // UDF bridge with mkiso.
        let iso = dir.join("u.iso");
        let mut v = Vec::new();
        let fs = FsArgs { udf: Some("2.01".into()), ..Default::default() };
        run(&SimPlatform::default(), &Cmd::Mkiso { out: iso.clone(), paths: vec![a.clone()], fs }, &mut v).unwrap();
        let mut f = std::fs::File::open(&iso).unwrap();
        let u = burno_fs::reader::udf_open(&mut f, 0).unwrap();
        assert_eq!(u.revision, 0x0201);
        assert_eq!(burno_fs::reader::udf_walk(&mut f, &u).unwrap()[0].path, "one.txt");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mkiso_and_burn_folder() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m6-{}", std::process::id()));
        let src = dir.join("My Photos");
        std::fs::create_dir_all(src.join("2026/December")).unwrap();
        std::fs::write(src.join("readme.txt"), b"hi").unwrap();
        std::fs::write(src.join("2026/December/beach day.jpg"), vec![9u8; 70_000]).unwrap();
        let iso = dir.join("out.iso");
        let mut v = Vec::new();
        run(
            &SimPlatform::default(),
            &Cmd::Mkiso { out: iso.clone(), paths: vec![src.clone()], fs: FsArgs::default() },
            &mut v,
        )
        .unwrap();
        let s = String::from_utf8(v).unwrap();
        assert!(s.contains("label MY_PHOTOS") && s.contains("2 files, 2 folders"), "{s}");
        let mut f = std::fs::File::open(&iso).unwrap();
        let vol = burno_fs::reader::open(&mut f, true).unwrap();
        let all = burno_fs::reader::walk(&mut f, &vol).unwrap();
        let jpg = all.iter().find(|e| e.path == "2026/December/beach day.jpg").unwrap();
        assert_eq!(burno_fs::reader::read_file(&mut f, jpg).unwrap(), vec![9u8; 70_000]);

        let disc = dir.join("dvd.img");
        let spec = burno_image::VirtualSpec::parse(&format!("dvd+r:{}", disc.display()));
        let vp = burno_image::VirtualPlatform::new(&[spec]).unwrap();
        let mut v = Vec::new();
        let c = Cmd::Burn {
            drive: "0".into(),
            paths: vec![src.clone()],
            fs: FsArgs { label: Some("Holiday".into()), ..Default::default() },
            speed: None,
            test: false,
            multisession: false,
            no_verify: false,
            no_bufe: false,
            no_opc: false,
            incremental: false,
            layer_break: None,
            overburn: false,
            dry_run: false,
        };
        run(&vp, &c, &mut v).unwrap();
        let s = String::from_utf8(v).unwrap();
        assert!(
            s.contains("Label      HOLIDAY") && s.contains("Contents   2 files") && s.contains("Verify     OK"),
            "{s}"
        );
        drop(vp);
        let mut f = std::fs::File::open(&disc).unwrap();
        let vol = burno_fs::reader::open(&mut f, true).unwrap();
        assert_eq!(vol.volume_id, "HOLIDAY");
        let all = burno_fs::reader::walk(&mut f, &vol).unwrap();
        let r = all.iter().find(|e| e.path == "readme.txt").unwrap();
        assert_eq!(burno_fs::reader::read_file(&mut f, r).unwrap(), b"hi");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn burn_virtual_blank() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.iso");
        let img: Vec<u8> = (0..300 * 2048u32 + 5).map(|i| (i % 253) as u8).collect();
        std::fs::write(&src, &img).unwrap();
        for (media, flow) in [("dvd-r", "DvdMinusDao"), ("cd-r", "CdSao")] {
            let disc = dir.join(format!("{media}.img"));
            let spec = burno_image::VirtualSpec::parse(&format!("{media}:{}", disc.display()));
            let vp = burno_image::VirtualPlatform::new(&[spec]).unwrap();
            let burn = |dry: bool| {
                let mut v = Vec::new();
                let c = Cmd::Burn {
                    drive: "0".into(),
                    paths: vec![src.clone()],
                    fs: FsArgs::default(),
                    speed: Some(8.0),
                    test: false,
                    multisession: false,
                    no_verify: false,
                    no_bufe: false,
                    no_opc: false,
                    incremental: false,
                    layer_break: None,
                    overburn: false,
                    dry_run: dry,
                };
                run(&vp, &c, &mut v).map(|_| String::from_utf8(v).unwrap())
            };
            let s = burn(true).unwrap();
            assert!(s.contains(&format!("Plan       {flow}")) && s.contains("301 blocks"), "{s}");
            let s = burn(false).unwrap();
            assert!(s.contains("Burned     301 blocks") && s.contains("Verify     OK"), "{s}");
            let mut on_disc = std::fs::read(&disc).unwrap();
            on_disc.truncate(img.len());
            assert_eq!(on_disc, img);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn erase_and_format_mock() {
        let mut p = SimPlatform::default();
        p.drives[1].2 = Some(burno_core::sim::SimDisc::cd_rw());
        p.drives[2].2 = Some(burno_core::sim::SimDisc::bd_re().unformatted());
        let go = |c: Cmd| {
            let mut v = Vec::new();
            run(&p, &c, &mut v).map(|_| String::from_utf8(v).unwrap())
        };
        assert!(go(Cmd::Erase { drive: "1".into(), full: false }).unwrap().contains("Erased"));
        assert!(go(Cmd::Format { drive: "2".into(), full: true }).unwrap().contains("Formatted  type 30h"));
        assert!(go(Cmd::Erase { drive: "0".into(), full: false }).is_err());
    }

    #[test]
    fn resolve_forms() {
        let p = SimPlatform::default();
        assert_eq!(resolve(&p, "1").unwrap().name, "MOCK1");
        assert_eq!(resolve(&p, "mock:0").unwrap().name, "MOCK0");
        assert!(resolve(&p, "Z").is_err());
        assert!(resolve(&p, "7").is_err());
    }

    #[test]
    fn audio_cd_cue_and_cd_extra() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m8-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/readme.txt"), b"extra").unwrap();
        let wav = |name: &str, secs: u32| {
            let n = 44_100 * secs * 4;
            let mut v = burno_audio::decode::wav_header(n).to_vec();
            v.extend((0..n).map(|i| (i % 253) as u8));
            let p = dir.join(name);
            std::fs::write(&p, v).unwrap();
            p
        };
        let (a, b) = (wav("one.wav", 5), wav("two.wav", 4));
        let disc = dir.join("cd.img");
        let vp =
            burno_image::VirtualPlatform::new(&[burno_image::VirtualSpec::parse(&format!("cd-r:{}", disc.display()))])
                .unwrap();
        let go = |c: Cmd| {
            let mut v = Vec::new();
            run(&vp, &c, &mut v).map(|_| String::from_utf8(v).unwrap())
        };
        let cd = CdArgs { multisession: true, ..Default::default() };
        let s = go(Cmd::Audio {
            drive: "0".into(),
            files: vec![a.clone(), b.clone()],
            cd: CdArgs { dry_run: true, ..cd.clone() },
            gap: 2.0,
            cd_text: false,
            title: Some("Holiday".into()),
            performer: None,
            mcn: None,
        })
        .unwrap();
        assert!(
            s.contains("CD SAO: 2 tracks") && s.contains("Track 02   audio  00:04.00  \"two\"  (gap 00:02.00)"),
            "{s}"
        );
        assert!(s.contains("CD-Text    yes"), "{s}");
        let s = go(Cmd::Audio {
            drive: "0".into(),
            files: vec![a, b],
            cd,
            gap: 2.0,
            cd_text: true,
            title: None,
            performer: None,
            mcn: Some("1234567890123".into()),
        })
        .unwrap();
        assert!(s.contains("Burned     2 tracks"), "{s}");
        // CD-Extra: data session appended after the audio session.
        let c = Cmd::Burn {
            drive: "0".into(),
            paths: vec![dir.join("data")],
            fs: FsArgs::default(),
            speed: None,
            test: false,
            multisession: false,
            no_verify: false,
            no_bufe: false,
            no_opc: false,
            incremental: false,
            layer_break: None,
            overburn: false,
            dry_run: false,
        };
        let s = go(c).unwrap();
        assert!(s.contains("Session    new data session at LBA") && s.contains("Verify     OK"), "{s}");
        let m = go(Cmd::Media { drive: "0".into() }).unwrap();
        assert!(m.contains("Sessions") || m.contains("session"), "{m}");
        drop(vp);
        // BIN/CUE on a fresh disc.
        let mut bin = Vec::new();
        for s in 0..400u32 {
            let mut sec = vec![(s % 200) as u8; 2352];
            sec[..16].fill(0xEE);
            bin.extend_from_slice(&sec);
        }
        std::fs::write(dir.join("game.bin"), &bin).unwrap();
        std::fs::write(
            dir.join("game.cue"),
            "FILE \"game.bin\" BINARY\n TRACK 01 MODE1/2352\n  INDEX 01 00:00:00\n TRACK 02 AUDIO\n  PREGAP 00:02:00\n  INDEX 01 00:02:00\n",
        )
        .unwrap();
        let disc2 = dir.join("cd2.img");
        let vp =
            burno_image::VirtualPlatform::new(&[burno_image::VirtualSpec::parse(&format!("cd-r:{}", disc2.display()))])
                .unwrap();
        let mut v = Vec::new();
        let c = Cmd::Burn {
            drive: "0".into(),
            paths: vec![dir.join("game.cue")],
            fs: FsArgs::default(),
            speed: None,
            test: false,
            multisession: false,
            no_verify: false,
            no_bufe: false,
            no_opc: false,
            incremental: false,
            layer_break: None,
            overburn: false,
            dry_run: false,
        };
        run(&vp, &c, &mut v).unwrap();
        let s = String::from_utf8(v).unwrap();
        assert!(s.contains("Track 01   data   00:02.00") && s.contains("Verify     track 01 OK"), "{s}");
        drop(vp);
        let img = std::fs::read(&disc2).unwrap();
        assert_eq!(img[2048], 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rip_dump_and_copy() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m9-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pcm = |secs: u32, k: u32| -> Vec<u8> { (0..44_100 * secs * 4).map(|i| (i * k % 251) as u8).collect() };
        let wav = |name: &str, data: &[u8]| {
            let mut v = burno_audio::decode::wav_header(data.len() as u32).to_vec();
            v.extend_from_slice(data);
            let p = dir.join(name);
            std::fs::write(&p, v).unwrap();
            p
        };
        let (pa, pb) = (pcm(5, 7), pcm(4, 3));
        let (a, b) = (wav("one.wav", &pa), wav("two.wav", &pb));
        let specs = [
            burno_image::VirtualSpec::parse(&format!("cd-r:{}", dir.join("src.img").display())),
            burno_image::VirtualSpec::parse(&format!("cd-r:{}", dir.join("dst.img").display())),
        ];
        let vp = burno_image::VirtualPlatform::new(&specs).unwrap();
        let go = |c: Cmd| {
            let mut v = Vec::new();
            run(&vp, &c, &mut v).map(|_| String::from_utf8(v).unwrap())
        };
        let s = go(Cmd::Audio {
            drive: "0".into(),
            files: vec![a, b],
            cd: CdArgs { verify_offset: Some(0), ..Default::default() },
            gap: 2.0,
            cd_text: true,
            title: Some("Holiday".into()),
            performer: Some("Band".into()),
            mcn: Some("0123456789012".into()),
        })
        .unwrap();
        assert!(s.contains("Verify     track 01 OK") && s.contains("Verify     track 02 OK"), "{s}");
        let rip_cmd = |drive: &str, out: &std::path::Path, format: &str| Cmd::Rip {
            drive: drive.into(),
            dir: out.to_path_buf(),
            format: format.into(),
            offset: "0".into(),
            tracks: vec![],
            no_c2: false,
            retries: 2,
            no_accuraterip: true,
            speed: None,
        };
        let r1 = dir.join("rip1");
        let s = go(rip_cmd("0", &r1, "flac")).unwrap();
        assert!(s.contains("Album      \"Holiday\" by Band") && s.contains("MCN        0123456789012"), "{s}");
        assert!(s.contains("Track 01   00:05.00  01 - one.flac  AR v1"), "{s}");
        assert!(s.contains("Ripped     2 tracks"), "{s}");
        assert!(r1.join("rip.log").exists());
        let decoded = |p: std::path::PathBuf| {
            let f = burno_audio::decode::open(&p).unwrap();
            let mut v = Vec::new();
            std::io::Read::read_to_end(&mut f.source.open().unwrap(), &mut v).unwrap();
            (v, f.tags)
        };
        let (got, tags) = decoded(r1.join("01 - one.flac"));
        assert!(got == pa, "track 1 differs");
        assert_eq!(tags.album.as_deref(), Some("Holiday"));
        assert!(decoded(r1.join("02 - two.flac")).0 == pb, "track 2 differs");
        // BIN/CUE dump with sub-channel
        let cue = dir.join("dump.cue");
        let s =
            go(Cmd::Dump { drive: "0".into(), image: cue.clone(), sub: true, retries: 1, skip_errors: false }).unwrap();
        assert!(s.contains("Dumped     825 sectors (2 tracks)"), "{s}");
        let text = std::fs::read_to_string(&cue).unwrap();
        for want in
            ["CATALOG 0123456789012", "TITLE \"Holiday\"", "TRACK 02 AUDIO", "INDEX 00 00:05:00", "INDEX 01 00:07:00"]
        {
            assert!(text.contains(want), "{want} missing in\n{text}");
        }
        assert_eq!(std::fs::metadata(dir.join("dump.sub")).unwrap().len(), 825 * 96);
        // disc copy 0 -> 1 through BIN/CUE, then rip the copy
        let s = go(Cmd::Copy { from: "0".into(), to: "1".into(), cd: CdArgs::default(), keep_image: None }).unwrap();
        assert!(s.contains("Burned     2 tracks"), "{s}");
        let r2 = dir.join("rip2");
        go(rip_cmd("1", &r2, "wav")).unwrap();
        assert!(decoded(r2.join("01 - one.wav")).0 == pa, "copied track 1 differs");
        assert!(decoded(r2.join("02 - two.wav")).0 == pb, "copied track 2 differs");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn image_formats_dump_convert_burn() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m10-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (pa, pb): (Vec<u8>, Vec<u8>) = (
            (0..44_100 * 4 * 4).map(|i| (i * 5 % 251) as u8).collect(),
            (0..44_100 * 3 * 4).map(|i| (i * 11 % 241) as u8).collect(),
        );
        let wav = |name: &str, data: &[u8]| {
            let mut v = burno_audio::decode::wav_header(data.len() as u32).to_vec();
            v.extend_from_slice(data);
            let p = dir.join(name);
            std::fs::write(&p, v).unwrap();
            p
        };
        let (a, b) = (wav("a.wav", &pa), wav("b.wav", &pb));
        let specs: Vec<_> = (0..3)
            .map(|n| burno_image::VirtualSpec::parse(&format!("cd-r:{}", dir.join(format!("d{n}.img")).display())))
            .collect();
        let vp = burno_image::VirtualPlatform::new(&specs).unwrap();
        let go = |c: Cmd| {
            let mut v = Vec::new();
            run(&vp, &c, &mut v).map(|_| String::from_utf8(v).unwrap())
        };
        go(Cmd::Audio {
            drive: "0".into(),
            files: vec![a, b],
            cd: CdArgs::default(),
            gap: 2.0,
            cd_text: true,
            title: Some("Formats".into()),
            performer: None,
            mcn: None,
        })
        .unwrap();
        for ext in ["ccd", "mds", "nrg"] {
            let p = dir.join(format!("disc.{ext}"));
            let s = go(Cmd::Dump { drive: "0".into(), image: p, sub: true, retries: 1, skip_errors: false }).unwrap();
            assert!(s.contains("(2 tracks) as"), "{s}");
        }
        let s = go(Cmd::Convert { input: dir.join("disc.nrg"), output: dir.join("conv.cue"), no_sub: false }).unwrap();
        assert!(s.contains("Converted") && s.contains("2 tracks"), "{s}");
        let s = go(Cmd::Convert { input: dir.join("conv.cue"), output: dir.join("conv.mds"), no_sub: false }).unwrap();
        assert!(s.contains("to MDS"), "{s}");
        assert!(go(Cmd::Convert { input: dir.join("conv.cue"), output: dir.join("x.zip"), no_sub: false }).is_err());
        let burn = |drive: &str, img: &std::path::Path| Cmd::Burn {
            drive: drive.into(),
            paths: vec![img.to_path_buf()],
            fs: FsArgs::default(),
            speed: None,
            test: false,
            multisession: false,
            no_verify: false,
            no_bufe: false,
            no_opc: false,
            incremental: false,
            layer_break: None,
            overburn: false,
            dry_run: false,
        };
        for (drive, img) in [("1", dir.join("conv.mds")), ("2", dir.join("disc.ccd"))] {
            let s = go(burn(drive, &img)).unwrap();
            assert!(s.contains("Burned     2 tracks"), "{s}");
            let out = dir.join(format!("rip{drive}"));
            go(Cmd::Rip {
                drive: drive.into(),
                dir: out.clone(),
                format: "wav".into(),
                offset: "0".into(),
                tracks: vec![],
                no_c2: false,
                retries: 1,
                no_accuraterip: true,
                speed: None,
            })
            .unwrap();
            let read = |n: &str| {
                let f = burno_audio::decode::open(&out.join(n)).unwrap();
                let mut v = Vec::new();
                std::io::Read::read_to_end(&mut f.source.open().unwrap(), &mut v).unwrap();
                v
            };
            // MDS has no CD-Text, so that copy's tracks have no titles
            let (n1, n2) = if drive == "1" { ("Track 01.wav", "Track 02.wav") } else { ("01 - a.wav", "02 - b.wav") };
            assert!(read(n1) == pa, "drive {drive} track 1 differs");
            assert!(read(n2) == pb, "drive {drive} track 2 differs");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parallel_burn_and_dl_media() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m11-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.iso");
        let img: Vec<u8> = (0..400 * 2048u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &img).unwrap();
        let specs: Vec<_> = ["dvd+r", "bd-r", "dvd+r-mdisc", "dvd+r-dl"]
            .iter()
            .enumerate()
            .map(|(n, m)| burno_image::VirtualSpec::parse(&format!("{m}:{}", dir.join(format!("d{n}.img")).display())))
            .collect();
        let vp = burno_image::VirtualPlatform::new(&specs).unwrap();
        let go = |c: Cmd| {
            let mut v = Vec::new();
            run(&vp, &c, &mut v).map(|_| String::from_utf8(v).unwrap())
        };
        let burn = |drive: &str, lb: Option<u32>| Cmd::Burn {
            drive: drive.into(),
            paths: vec![src.clone()],
            fs: FsArgs::default(),
            speed: None,
            test: false,
            multisession: false,
            no_verify: false,
            no_bufe: false,
            no_opc: false,
            incremental: false,
            layer_break: lb,
            overburn: false,
            dry_run: false,
        };
        assert!(go(burn("0,0", None)).unwrap_err().to_string().contains("twice"));
        let s = go(burn("0, 1,2", None)).unwrap();
        for n in ["VIRT0", "VIRT1", "VIRT2"] {
            assert!(s.contains(&format!("Burned     {n}: 400 blocks")) && s.contains("verify OK"), "{s}");
        }
        for n in 0..3 {
            let mut on_disc = std::fs::read(dir.join(format!("d{n}.img"))).unwrap();
            on_disc.truncate(img.len());
            assert!(on_disc == img, "drive {n} differs");
        }
        // discs are no longer blank
        assert!(go(burn("0,1", None)).unwrap_err().to_string().contains("blank"));
        // DL media info and a layer break that leaves L1 bigger than L0
        let s = go(Cmd::Media { drive: "3".into() }).unwrap();
        assert!(s.contains("Layer 0    2086912 blocks (maximum, not set yet)"), "{s}");
        assert!(go(burn("3", Some(160))).unwrap_err().to_string().contains("layer 1 larger"));
        let s = go(Cmd::Media { drive: "2".into() }).unwrap();
        assert!(s.contains("(M-DISC)"), "{s}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn dump_tree(d: &burno_fs::Dir, host: &std::path::Path) {
        std::fs::create_dir_all(host).unwrap();
        for (n, node) in &d.entries {
            match node {
                burno_fs::Node::Dir(x) => dump_tree(x, &host.join(n)),
                burno_fs::Node::File(f) => {
                    let burno_fs::Content::Mem(m) = &f.content else { panic!() };
                    std::fs::write(host.join(n), m.as_ref()).unwrap();
                }
            }
        }
    }

    #[test]
    fn video_dvd_and_bd() {
        let dir = std::env::temp_dir().join(format!("burno-cli-m12-{}", std::process::id()));
        let dvd = dir.join("Movie");
        dump_tree(&burno_fs::video::sample_dvd(2, true), &dvd);
        let mut bd = burno_fs::Dir::new();
        bd.add_bytes("BDMV/index.bdmv", b"INDX0200\0\0\0\0".to_vec()).unwrap();
        bd.add_bytes("BDMV/MovieObject.bdmv", b"MOBJ0200\0\0\0\0".to_vec()).unwrap();
        bd.add_bytes("BDMV/PLAYLIST/00000.mpls", b"MPLS0200".to_vec()).unwrap();
        bd.add_bytes("BDMV/CLIPINF/00000.clpi", b"HDMV0200".to_vec()).unwrap();
        bd.add_bytes("BDMV/STREAM/00000.m2ts", (0..300_000u32).map(|i| i as u8).collect()).unwrap();
        let bdsrc = dir.join("Film");
        dump_tree(&bd, &bdsrc);
        let specs: Vec<_> = ["dvd+r", "bd-r"]
            .iter()
            .enumerate()
            .map(|(n, m)| burno_image::VirtualSpec::parse(&format!("{m}:{}", dir.join(format!("d{n}.img")).display())))
            .collect();
        let vp = burno_image::VirtualPlatform::new(&specs).unwrap();
        let go = |c: Cmd| {
            let mut v = Vec::new();
            run(&vp, &c, &mut v).map(|_| String::from_utf8(v).unwrap())
        };
        let fs = |video: &str, udf: Option<&str>| FsArgs {
            video: Some(video.into()),
            udf: udf.map(Into::into),
            ..Default::default()
        };
        let burn = |drive: &str, src: &std::path::Path, fs: FsArgs| Cmd::Burn {
            drive: drive.into(),
            paths: vec![src.to_path_buf()],
            fs,
            speed: None,
            test: false,
            multisession: false,
            no_verify: false,
            no_bufe: false,
            no_opc: false,
            incremental: false,
            layer_break: None,
            overburn: false,
            dry_run: false,
        };
        // DVD-Video: names upper-cased, title set addresses fixed, contiguous on the disc.
        let iso = dir.join("movie.iso");
        let s = go(Cmd::Mkiso { out: iso.clone(), paths: vec![dvd.clone()], fs: fs("dvd", None) }).unwrap();
        assert!(s.contains("Note       renamed VIDEO_TS/vts_01_1.vob to VTS_01_1.VOB"), "{s}");
        assert!(s.contains("fixed the start sector of 2 title(s)"), "{s}");
        assert!(s.contains("DVD-Video, ISO 9660 + UDF 1.02") && s.contains("Cells      7 cell boundaries"), "{s}");
        assert!(go(burn("0", &dvd, fs("dvd", Some("2.50")))).unwrap_err().to_string().contains("needs UDF 1.02"));
        let s = go(burn("0", &dvd, fs("dvd", None))).unwrap();
        assert!(s.contains("Verify     OK"), "{s}");
        let mut f = std::fs::File::open(dir.join("d0.img")).unwrap();
        let u = burno_fs::reader::udf_open(&mut f, 0).unwrap();
        let all = burno_fs::reader::udf_walk(&mut f, &u).unwrap();
        let at = |p: &str| all.iter().find(|e| e.path == p).unwrap_or_else(|| panic!("{p}")).extents[0].0;
        assert!(all.iter().any(|e| e.path == "AUDIO_TS" && e.is_dir));
        let ifo = all.iter().find(|e| e.path == "VIDEO_TS/VIDEO_TS.IFO").unwrap();
        let ifo_data = burno_fs::reader::read_file(&mut f, ifo).unwrap();
        let vts2 = u32::from_be_bytes(ifo_data[2048 + 8 + 12 + 8..][..4].try_into().unwrap());
        assert_eq!(at("VIDEO_TS/VTS_02_0.IFO") - at("VIDEO_TS/VIDEO_TS.IFO"), vts2);
        assert_eq!(at("VIDEO_TS/VTS_01_0.IFO"), at("VIDEO_TS/VIDEO_TS.IFO") + 10);
        // BD-Video: UDF 2.50 with a metadata partition, CERTIFICATE added.
        assert!(go(burn("1", &bdsrc, fs("bd", Some("1.02")))).unwrap_err().to_string().contains("2.50 or 2.60"));
        let s = go(burn("1", &bdsrc, fs("bd", None))).unwrap();
        assert!(s.contains("BD-Video, ISO 9660 + Joliet + UDF 2.50") && s.contains("Verify     OK"), "{s}");
        let mut f = std::fs::File::open(dir.join("d1.img")).unwrap();
        let u = burno_fs::reader::udf_open(&mut f, 0).unwrap();
        assert_eq!(u.revision, 0x0250);
        assert!(u.metadata.is_some());
        let all = burno_fs::reader::udf_walk(&mut f, &u).unwrap();
        assert!(all.iter().any(|e| e.path == "CERTIFICATE" && e.is_dir));
        let m2ts = all.iter().find(|e| e.path == "BDMV/STREAM/00000.m2ts").unwrap();
        let data = burno_fs::reader::read_file(&mut f, m2ts).unwrap();
        assert!(data.len() == 300_000 && data.iter().enumerate().all(|(i, &b)| b == i as u8));
        drop(vp);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
