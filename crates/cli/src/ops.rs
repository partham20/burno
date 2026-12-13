//! Long operations with a progress line and Ctrl-C cancel.

use crate::Res;
use burno_core::job::{Cancel, Event, Job, Stage};
use burno_core::read::{hash_reader, hex, Digests, ReadOptions};
use burno_core::{Drive, MmcError, ScsiTransport};
use std::fs::File;
use std::io::{BufWriter, IsTerminal, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

static CURRENT: OnceLock<Mutex<Option<Cancel>>> = OnceLock::new();

pub fn install_ctrlc() {
    let _ = CURRENT.set(Mutex::new(None));
    let _ = ctrlc::set_handler(|| {
        if let Some(c) = CURRENT.get().and_then(|m| m.lock().ok()).and_then(|g| g.clone()) {
            eprintln!("\ncancelling...");
            c.cancel();
        } else {
            std::process::exit(130);
        }
    });
}

fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Preparing => "Preparing",
        Stage::Calibrating => "Calibrating",
        Stage::Reading => "Reading",
        Stage::Writing => "Writing",
        Stage::Closing => "Closing",
        Stage::Verifying => "Verifying",
        Stage::Erasing => "Erasing",
        Stage::Formatting => "Formatting",
        Stage::Done => "Done",
    }
}

/// Run a job, drawing progress on stderr until it ends.
pub fn run_job<T: Send + 'static>(job: Job<T>, one_x: f64) -> Result<T, MmcError> {
    if let Some(m) = CURRENT.get() {
        *m.lock().unwrap() = Some(job.cancel.clone());
    }
    let tty = std::io::stderr().is_terminal();
    let mut stage = Stage::Preparing;
    let (mut pct, mut x, mut buf) = (0.0, 0.0, String::new());
    let mut dirty = false;
    loop {
        match job.events.recv_timeout(Duration::from_millis(250)) {
            Ok(Event::Stage(s)) => {
                if dirty {
                    eprintln!();
                }
                stage = s;
                pct = 0.0;
                dirty = false;
                if !tty && s != Stage::Done {
                    eprintln!("{}...", stage_name(s));
                }
            }
            Ok(Event::Progress { done, total }) => {
                pct = if total > 0 { done as f64 * 100.0 / total as f64 } else { 0.0 };
                dirty = true;
            }
            Ok(Event::Speed { kbps }) => x = kbps as f64 / one_x,
            Ok(Event::Buffer { host, drive }) => {
                buf = match drive {
                    Some(d) => format!("  buf {host:>3}% drv {d:>3}%"),
                    None => format!("  buf {host:>3}%"),
                }
            }
            Ok(Event::Info(m)) => {
                if dirty {
                    eprintln!();
                    dirty = false;
                }
                eprintln!("{m}");
            }
            Ok(Event::Warn(m)) => {
                if dirty {
                    eprintln!();
                    dirty = false;
                }
                eprintln!("warning: {m}");
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if dirty && tty {
            eprint!("\r{:<10} {pct:5.1}%  {x:5.1}x{buf}   ", stage_name(stage));
        }
    }
    if dirty {
        eprintln!();
    }
    if let Some(m) = CURRENT.get() {
        *m.lock().unwrap() = None;
    }
    job.join()
}

pub fn print_digests(d: &Digests, out: &mut dyn Write) -> Res {
    writeln!(out, "MD5        {}", hex(&d.md5))?;
    writeln!(out, "SHA-256    {}", hex(&d.sha256))?;
    Ok(())
}

fn one_x<T: ScsiTransport>(d: &mut Drive<T>) -> f64 {
    d.current_profile().map(burno_core::perf::one_x_kbps).unwrap_or(1385.0)
}

pub fn read<T: ScsiTransport + 'static>(mut d: Drive<T>, path: &Path, o: ReadOptions, out: &mut dyn Write) -> Res {
    let f = File::create(path)?;
    let ox = one_x(&mut d);
    let job = Job::spawn(move |ctx| {
        let mut w = BufWriter::with_capacity(1 << 20, f);
        d.read_to_image(&mut w, &o, ctx)
    });
    match run_job(job, ox) {
        Ok((r, dg)) => {
            writeln!(out, "Read       {} blocks ({} bytes) to {}", r.blocks, r.blocks * 2048, path.display())?;
            if r.trimmed > 0 {
                writeln!(out, "Run-out    {} block(s) at track end skipped", r.trimmed)?;
            }
            if !r.bad.is_empty() {
                writeln!(out, "Bad blocks {} zero-filled: {:?}", r.bad.len(), &r.bad[..r.bad.len().min(20)])?;
            }
            print_digests(&dg, out)
        }
        Err(e) => {
            let _ = std::fs::remove_file(path);
            Err(format!("{e} (partial image removed)").into())
        }
    }
}

pub fn verify<T: ScsiTransport + 'static>(mut d: Drive<T>, image: &Path, out: &mut dyn Write) -> Res {
    let f = File::open(image)?;
    let len = f.metadata()?.len();
    let ox = one_x(&mut d);
    let job = Job::spawn(move |ctx| {
        let (start, _) = d.data_extent()?;
        let mut r = std::io::BufReader::with_capacity(1 << 20, f);
        d.verify(&mut r, start, len, ctx)
    });
    let dg = run_job(job, ox)?;
    writeln!(out, "Verify     OK ({} bytes match)", len)?;
    print_digests(&dg, out)
}

pub fn hash_disc<T: ScsiTransport + 'static>(mut d: Drive<T>, out: &mut dyn Write) -> Res {
    let ox = one_x(&mut d);
    let job = Job::spawn(move |ctx| d.hash_disc(&ReadOptions::default(), ctx));
    let (r, dg) = run_job(job, ox)?;
    writeln!(out, "Blocks     {}", r.blocks)?;
    print_digests(&dg, out)
}

pub fn hash_file(path: &Path, out: &mut dyn Write) -> Res {
    let f = File::open(path)?;
    let len = f.metadata()?.len();
    let job = Job::spawn(move |ctx| {
        let mut r = std::io::BufReader::with_capacity(1 << 20, f);
        hash_reader(&mut r, ctx, len)
    });
    let dg = run_job(job, 1385.0)?;
    writeln!(out, "Bytes      {len}")?;
    print_digests(&dg, out)
}

/// What to burn: an image file, or a tree built into ISO 9660 + Joliet on the fly.
struct Input {
    src: Box<dyn burno_core::burn::Source>,
    label: Option<String>,
    summary: Option<String>,
}

fn is_image(p: &Path) -> bool {
    p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "iso" | "img" | "udf"))
}

fn build_tree(
    paths: &[std::path::PathBuf],
    a: &crate::FsArgs,
) -> Result<burno_fs::IsoImage, Box<dyn std::error::Error>> {
    let mut root = burno_fs::Dir::new();
    let single_dir = paths.len() == 1 && paths[0].is_dir() && !a.keep_folder;
    if single_dir {
        root.add_contents(&paths[0])?;
    } else {
        for p in paths {
            root.add_path(p)?;
        }
    }
    let label = a.label.clone().unwrap_or_else(|| {
        if single_dir {
            paths[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "BURNO".into())
        } else {
            "BURNO".into()
        }
    });
    let boot = (a.boot.is_some() || a.efi.is_some()).then(|| burno_fs::BootOptions {
        bios: a.boot.clone().map(|image| burno_fs::BiosBoot {
            image,
            load_sectors: a.boot_load_size,
            info_table: a.boot_info_table,
        }),
        efi: a.efi.clone(),
    });
    let o = burno_fs::IsoOptions { volume_id: label, joliet: !a.no_joliet, boot, ..Default::default() };
    Ok(burno_fs::iso9660::build(&root, &o)?)
}

fn input(paths: &[std::path::PathBuf], a: &crate::FsArgs) -> Result<Input, Box<dyn std::error::Error>> {
    if paths.len() == 1 && is_image(&paths[0]) {
        let iso = burno_image::Iso::open(&paths[0])?;
        let label = iso.label.clone();
        return Ok(Input { src: Box::new(iso), label, summary: None });
    }
    let img = build_tree(paths, a)?;
    let summary = format!(
        "{} files, {} folders, ISO 9660 + {}",
        img.files,
        img.dirs - 1,
        if a.no_joliet { "no Joliet" } else { "Joliet" }
    );
    Ok(Input { label: Some(img.volume_id.clone()), summary: Some(summary), src: Box::new(img) })
}

pub fn mkiso(path: &Path, paths: &[std::path::PathBuf], a: &crate::FsArgs, out: &mut dyn Write) -> Res {
    let img = build_tree(paths, a)?;
    let mut f = BufWriter::with_capacity(1 << 20, File::create(path)?);
    let n = img.write_to(&mut f)?;
    f.flush()?;
    writeln!(out, "Wrote      {} ({} sectors, {} bytes), label {}", path.display(), img.sectors, n, img.volume_id)?;
    writeln!(out, "Contents   {} files, {} folders", img.files, img.dirs - 1)?;
    Ok(())
}

pub fn burn<T: ScsiTransport + 'static>(
    mut d: Drive<T>,
    paths: &[std::path::PathBuf],
    fs: &crate::FsArgs,
    o: burno_core::burn::BurnOptions,
    dry_run: bool,
    out: &mut dyn Write,
) -> Res {
    let src = input(paths, fs)?;
    let plan = d.plan_burn(src.src.len_bytes(), &o)?;
    writeln!(
        out,
        "Plan       {:?}: {} blocks ({} written) at LBA {}, {} free on {}",
        plan.flow,
        plan.blocks,
        plan.write_blocks,
        plan.start,
        plan.free,
        crate::medium(plan.profile)
    )?;
    if let Some(l) = &src.label {
        writeln!(out, "Label      {l}")?;
    }
    if let Some(s) = &src.summary {
        writeln!(out, "Contents   {s}")?;
    }
    if dry_run {
        return Ok(());
    }
    let ox = one_x(&mut d);
    let job = Job::spawn(move |ctx| d.burn(src.src.as_ref(), &o, ctx));
    let r = run_job(job, ox)?;
    let what = if r.test { "Simulated" } else { "Burned" };
    writeln!(out, "{what:<10} {} blocks in {:.1}s", r.plan.blocks, r.elapsed.as_secs_f64())?;
    if let Some(dg) = &r.verified {
        writeln!(out, "Verify     OK")?;
        print_digests(dg, out)?;
    }
    Ok(())
}

pub fn erase<T: ScsiTransport + 'static>(d: Drive<T>, full: bool, out: &mut dyn Write) -> Res {
    let mut d = d;
    let job = Job::spawn(move |ctx| d.erase(full, ctx));
    run_job(job, 1.0)?;
    writeln!(out, "Erased     ({})", if full { "full" } else { "quick" })?;
    Ok(())
}

pub fn format<T: ScsiTransport + 'static>(d: Drive<T>, full: bool, out: &mut dyn Write) -> Res {
    let mut d = d;
    let kind = if full { burno_core::erase::FormatKind::Full } else { burno_core::erase::FormatKind::Quick };
    let job = Job::spawn(move |ctx| d.format(kind, ctx));
    let (t, blocks) = run_job(job, 1.0)?;
    writeln!(out, "Formatted  type {t:02X}h, {blocks} blocks")?;
    Ok(())
}
