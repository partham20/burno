//! `burno` command-line interface.

use burno_core::config::{feature_name, interface_name, profile_name, Rt};
use burno_core::logging::LoggingTransport;
use burno_core::mock::MockPlatform;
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
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let level = if cli.trace { log::LevelFilter::Trace } else { log::LevelFilter::Warn };
    env_logger::Builder::new().filter_level(level).format_timestamp_millis().init();
    let mut out = std::io::stdout().lock();
    let r = if cli.mock { run(&MockPlatform::default(), &cli.cmd, &mut out) } else { native(&cli.cmd, &mut out) };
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

fn run<P: Platform>(p: &P, cmd: &Cmd, out: &mut dyn Write) -> Res {
    match cmd {
        Cmd::Drives => drives(p, out),
        Cmd::Info { drive } => info(p, &resolve(p, drive)?, out),
    }
}

fn open<P: Platform>(p: &P, id: &DriveId) -> Result<Drive<LoggingTransport<P::Transport>>, MmcError> {
    Ok(Drive::new(LoggingTransport::new(p.open(id)?, id.name.clone())))
}

fn medium(p: u16) -> String {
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
fn resolve<P: Platform>(p: &P, s: &str) -> Res<DriveId> {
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
        run(&MockPlatform::default(), &cmd, &mut v).unwrap();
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
    fn resolve_forms() {
        let p = MockPlatform::default();
        assert_eq!(resolve(&p, "1").unwrap().name, "MOCK1");
        assert_eq!(resolve(&p, "mock:0").unwrap().name, "MOCK0");
        assert!(resolve(&p, "Z").is_err());
        assert!(resolve(&p, "7").is_err());
    }
}
