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

/// Receives job progress instead of the stderr progress line (the GUI sets one per operation).
pub trait Observer: Send + Sync {
    /// `drive` is set for parallel burns on several drives; `one_x` converts `Event::Speed` to x.
    fn event(&self, drive: Option<&str>, e: &Event, one_x: f64);
    /// Polled about ten times a second; `true` cancels the running job.
    fn cancelled(&self) -> bool;
}

thread_local! {
    static OBSERVER: std::cell::RefCell<Option<std::sync::Arc<dyn Observer>>> = const { std::cell::RefCell::new(None) };
}

/// Run `f` on this thread with `o` receiving the progress of every job it starts.
pub fn with_observer<R>(o: std::sync::Arc<dyn Observer>, f: impl FnOnce() -> R) -> R {
    let prev = OBSERVER.with(|c| c.replace(Some(o)));
    let r = f();
    OBSERVER.with(|c| *c.borrow_mut() = prev);
    r
}

fn observer() -> Option<std::sync::Arc<dyn Observer>> {
    OBSERVER.with(|c| c.borrow().clone())
}

fn observe<T: Send + 'static>(job: Job<T>, one_x: f64, o: &dyn Observer) -> Result<T, MmcError> {
    loop {
        match job.events.recv_timeout(Duration::from_millis(100)) {
            Ok(e) => o.event(None, &e, one_x),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if o.cancelled() {
            job.cancel.cancel();
        }
    }
    job.join()
}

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
    if let Some(o) = observer() {
        return observe(job, one_x, o.as_ref());
    }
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

pub fn one_x<T: ScsiTransport>(d: &mut Drive<T>) -> f64 {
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

pub fn scan<T: ScsiTransport + 'static>(
    mut d: Drive<T>,
    o: burno_core::scan::ScanOptions,
    csv: Option<&Path>,
    out: &mut dyn Write,
) -> Res {
    let ox = one_x(&mut d);
    let job = Job::spawn(move |ctx| d.quality_scan(&o, ctx));
    let r = run_job(job, ox)?;
    let name = burno_core::config::profile_name(r.profile);
    writeln!(out, "Scan       {name}, LBA {} to {} ({} sectors)", r.start, r.end, r.end - r.start)?;
    if r.c2 {
        writeln!(
            out,
            "C2         {} bytes in {} sectors (max {} sectors/s)",
            r.c2_bytes(),
            r.c2_sectors(),
            r.c2_max()
        )?;
    } else if burno_core::config::family(r.profile) == burno_core::config::Family::Cd {
        writeln!(out, "C2         not read (drive gives no C2 pointers, or --no-c2)")?;
    }
    writeln!(out, "Unreadable {} sectors", r.unreadable.len())?;
    if !r.unreadable.is_empty() {
        writeln!(out, "  at       {:?}", &r.unreadable[..r.unreadable.len().min(20)])?;
    }
    let (avg, min, max) = r.speed();
    writeln!(out, "Speed      avg {avg:.1}x, min {min:.1}x, max {max:.1}x")?;
    writeln!(out, "Result     {}", r.verdict())?;
    if let Some(p) = csv {
        std::fs::write(p, r.csv())?;
        writeln!(out, "CSV        {}", p.display())?;
    }
    Ok(())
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
    /// Session start the image was built for (multisession).
    start: Option<u32>,
    /// What the video layout changed or found (printed before the burn).
    notes: Vec<String>,
    /// DVD-Video cell starts: where a double-layer break may go.
    cells: Vec<u32>,
}

/// An image built from files.
struct Built {
    img: burno_fs::IsoImage,
    notes: Vec<String>,
    cells: Vec<u32>,
}

fn is_image(p: &Path) -> bool {
    p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "iso" | "img" | "udf"))
}

/// Earlier session to carry forward: (tree, label, absolute start of the new session).
type Prev = (burno_fs::Dir, String, u32);

fn build_tree(
    paths: &[std::path::PathBuf],
    a: &crate::FsArgs,
    prev: Option<Prev>,
    appendable: bool,
) -> Result<Built, Box<dyn std::error::Error>> {
    let mut new = burno_fs::Dir::new();
    let single_dir = paths.len() == 1 && paths[0].is_dir() && !a.keep_folder;
    if single_dir {
        new.add_contents(&paths[0])?;
    } else {
        for p in paths {
            new.add_path(p)?;
        }
    }
    let (mut root, prev_label, start) = match prev {
        Some((mut old, label, start)) => {
            old.overlay(new);
            (old, Some(label).filter(|l| !l.is_empty()), start)
        }
        None => (new, None, 0),
    };
    let label = a.label.clone().or(prev_label).unwrap_or_else(|| {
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
    let mut udf = match &a.udf {
        Some(r) => Some(
            burno_fs::UdfRev::parse(r)
                .ok_or_else(|| format!("unknown UDF revision {r:?} (1.02, 2.01, 2.50 or 2.60)"))?,
        ),
        None if start == 0 && !appendable && root.largest_file() >= 0xFFFF_F800 => Some(burno_fs::UdfRev::V102),
        None => None,
    };
    let video = a.video.as_deref();
    let (mut notes, mut order) = (Vec::new(), Vec::new());
    if let Some(v) = video {
        if start != 0 || appendable {
            return Err("a video disc is written to a blank disc in one closed session".into());
        }
        if boot.is_some() {
            return Err("a video disc cannot be bootable".into());
        }
        use burno_fs::UdfRev::*;
        let (p, default, ok): (_, _, &[burno_fs::UdfRev]) = match v {
            "dvd" => (burno_fs::video::dvd_video(&mut root)?, V102, &[V102]),
            _ => (burno_fs::video::bd_video(&mut root)?, V250, &[V250, V260]),
        };
        let rev = udf.unwrap_or(default);
        if !ok.contains(&rev) {
            return Err(format!("--video {v} needs UDF {}", if v == "dvd" { "1.02" } else { "2.50 or 2.60" }).into());
        }
        udf = Some(rev);
        notes = p.notes;
        order = p.data_order;
    }
    let o = burno_fs::IsoOptions {
        volume_id: label,
        joliet: !a.no_joliet && video != Some("dvd"),
        boot,
        udf,
        start_lba: start,
        data_order: order,
        ..Default::default()
    };
    let img = burno_fs::iso9660::build(&root, &o)?;
    let cells = if video == Some("dvd") { burno_fs::video::dvd_cell_starts(&root, &img.layout)? } else { Vec::new() };
    Ok(Built { img, notes, cells })
}

fn input(
    paths: &[std::path::PathBuf],
    a: &crate::FsArgs,
    prev: Option<Prev>,
    appendable: bool,
) -> Result<Input, Box<dyn std::error::Error>> {
    if paths.len() == 1 && is_image(&paths[0]) {
        let iso = burno_image::Iso::open(&paths[0])?;
        let label = iso.label.clone();
        return Ok(Input {
            src: Box::new(iso),
            label,
            summary: None,
            start: None,
            notes: Vec::new(),
            cells: Vec::new(),
        });
    }
    let Built { img, notes, cells } = build_tree(paths, a, prev, appendable)?;
    let summary = format!("{} files, {} folders, {}", img.files, img.dirs - 1, fs_name(&img, a));
    let start = (img.start_lba > 0).then_some(img.start_lba);
    Ok(Input { label: Some(img.volume_id.clone()), summary: Some(summary), start, src: Box::new(img), notes, cells })
}

fn fs_name(img: &burno_fs::IsoImage, a: &crate::FsArgs) -> String {
    let joliet = !a.no_joliet && a.video.as_deref() != Some("dvd");
    let mut s = String::from(if joliet { "ISO 9660 + Joliet" } else { "ISO 9660" });
    if let Some(r) = img.udf {
        s += &format!(" + UDF {}.{:02x}", r.bcd() >> 8, r.bcd() & 0xFF);
    }
    match a.video.as_deref() {
        Some("dvd") => s.insert_str(0, "DVD-Video, "),
        Some(_) => s.insert_str(0, "BD-Video, "),
        None => {}
    }
    s
}

fn print_notes(notes: &[String], out: &mut dyn Write) -> Res {
    for n in notes {
        writeln!(out, "Note       {n}")?;
    }
    Ok(())
}

pub fn mkiso(path: &Path, paths: &[std::path::PathBuf], a: &crate::FsArgs, out: &mut dyn Write) -> Res {
    let Built { img, notes, cells } = build_tree(paths, a, None, false)?;
    print_notes(&notes, out)?;
    let mut f = BufWriter::with_capacity(1 << 20, File::create(path)?);
    let n = img.write_to(&mut f)?;
    f.flush()?;
    writeln!(out, "Wrote      {} ({} sectors, {} bytes), label {}", path.display(), img.sectors, n, img.volume_id)?;
    writeln!(out, "Contents   {} files, {} folders, {}", img.files, img.dirs - 1, fs_name(&img, a))?;
    if !cells.is_empty() {
        writeln!(out, "Cells      {} cell boundaries (layer break candidates)", cells.len())?;
    }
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
    if paths.len() == 1 && paths[0].extension().is_some_and(|e| e.eq_ignore_ascii_case("cue")) {
        return burn_cue(d, &paths[0], o, dry_run, out);
    }
    if paths.len() == 1
        && paths[0].extension().is_some_and(|e| ["ccd", "mds", "nrg"].iter().any(|x| e.eq_ignore_ascii_case(x)))
    {
        return burn_image(d, &paths[0], o, dry_run, out);
    }
    let files = !(paths.len() == 1 && is_image(&paths[0]));
    if files && fs.udf.is_some() && !o.finalize {
        return Err(
            "UDF cannot be added to a multisession disc (needs a VAT); leave out --udf or --multisession".into()
        );
    }
    let mut prev = None;
    if files && !fs.no_import {
        if let Some(s) = d.last_session_start()? {
            let nwa = d.next_writable()?.ok_or_else(|| MmcError::Invalid("disc is full or closed".into()))?;
            let (tree, label) = burno_fs::reader::import(&mut d.reader(), s).map_err(|e| {
                format!("cannot read the previous session at LBA {s} ({e}); use --no-import to burn without its files")
            })?;
            let (n, _, _) = tree.stats();
            writeln!(out, "Import     {n} files from the session at LBA {s}; new session at LBA {nwa}")?;
            prev = Some((tree, label, nwa));
        }
    }
    if files && prev.is_none() && d.read_disc_info()?.status == burno_core::media::DiscStatus::Appendable {
        // Appendable disc with nothing to import (audio session of a CD-Extra, or --no-import):
        // the new file system still has to be built for the address it is written at.
        if let Some(nwa) = d.next_writable()?.filter(|&n| n > 0) {
            writeln!(out, "Session    new data session at LBA {nwa}")?;
            prev = Some((burno_fs::Dir::new(), String::new(), nwa));
        }
    }
    let src = input(paths, fs, prev, !o.finalize)?;
    print_notes(&src.notes, out)?;
    let mut o = o;
    o.layer_break_candidates = src.cells.clone();
    let plan = d.plan_burn(src.src.len_bytes(), &o)?;
    if let Some(s) = src.start {
        if s != plan.start {
            return Err(format!("session was built for LBA {s} but the drive will write at {}", plan.start).into());
        }
    }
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

/// Burn the same image or file set on several drives at once (blank discs only).
pub fn burn_many<T: ScsiTransport + 'static>(
    drives: Vec<(String, Drive<T>)>,
    paths: &[std::path::PathBuf],
    fs: &crate::FsArgs,
    o: burno_core::burn::BurnOptions,
    dry_run: bool,
    out: &mut dyn Write,
) -> Res {
    if paths.len() == 1
        && paths[0].extension().is_some_and(|e| ["cue", "ccd", "mds", "nrg"].iter().any(|x| e.eq_ignore_ascii_case(x)))
    {
        return Err("parallel burns take an ISO image or files and folders (burn CD images one drive at a time)".into());
    }
    let mut seen = std::collections::HashSet::new();
    if let Some((n, _)) = drives.iter().find(|(n, _)| !seen.insert(n.to_ascii_lowercase())) {
        return Err(format!("drive {n} is listed twice").into());
    }
    let mut ds = drives;
    for (n, d) in &mut ds {
        if d.read_disc_info()?.status != burno_core::media::DiscStatus::Empty {
            return Err(format!("{n}: parallel burns need a blank disc in every drive").into());
        }
    }
    let inp = input(paths, fs, None, !o.finalize)?;
    print_notes(&inp.notes, out)?;
    let mut o = o;
    o.layer_break_candidates = inp.cells;
    let src = std::sync::Arc::new(inp.src);
    let mut jobs = Vec::new();
    let mut ox = 1385.0;
    for (n, mut d) in ds {
        let plan = d.plan_burn(src.len_bytes(), &o).map_err(|e| format!("{n}: {e}"))?;
        ox = burno_core::perf::one_x_kbps(plan.profile);
        writeln!(
            out,
            "Plan       {n}: {:?}, {} blocks on {}{}",
            plan.flow,
            plan.blocks,
            crate::medium(plan.profile),
            plan.layer_break.map(|l| format!(", layer break {l}")).unwrap_or_default()
        )?;
        jobs.push((n, d));
    }
    if dry_run {
        return Ok(());
    }
    let jobs: Vec<_> = jobs
        .into_iter()
        .map(|(n, mut d)| {
            let (src, o) = (src.clone(), o.clone());
            (n, Job::spawn(move |ctx| d.burn(src.as_ref().as_ref(), &o, ctx)))
        })
        .collect();
    if let Some(m) = CURRENT.get() {
        // Ctrl+C cancels the first; the others are cancelled below once it stops.
        *m.lock().unwrap() = Some(jobs[0].1.cancel.clone());
    }
    let obs = observer();
    let tty = obs.is_none() && std::io::stderr().is_terminal();
    let mut state: Vec<(Stage, f64, bool)> = vec![(Stage::Preparing, 0.0, false); jobs.len()];
    let mut live = jobs.len();
    while live > 0 {
        live = 0;
        let mut line = false;
        for (i, (n, j)) in jobs.iter().enumerate() {
            loop {
                let ev = j.events.try_recv();
                if let (Some(o), Ok(e)) = (&obs, &ev) {
                    o.event(Some(n), e, ox);
                    continue;
                }
                match ev {
                    Ok(Event::Stage(s)) => {
                        state[i].0 = s;
                        state[i].1 = 0.0;
                        if !tty && s != Stage::Done {
                            eprintln!("{n}: {}...", stage_name(s));
                        }
                    }
                    Ok(Event::Progress { done, total }) if total > 0 => {
                        state[i].1 = done as f64 * 100.0 / total as f64;
                        line = true;
                    }
                    Ok(Event::Info(m)) => eprintln!("\r{n}: {m}"),
                    Ok(Event::Warn(m)) => eprintln!("\r{n}: warning: {m}"),
                    Ok(_) => {}
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        live += 1;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        state[i].2 = true;
                        break;
                    }
                }
            }
        }
        if obs.as_ref().is_some_and(|o| o.cancelled()) {
            jobs[0].1.cancel.cancel();
        }
        if jobs[0].1.cancel.is_cancelled() {
            for (_, j) in &jobs[1..] {
                j.cancel.cancel();
            }
        }
        if line && tty {
            let s: Vec<String> = jobs
                .iter()
                .zip(&state)
                .map(|((n, _), (st, p, _))| format!("{n} {} {p:5.1}%", stage_name(*st)))
                .collect();
            eprint!("\r{}   ", s.join("  "));
        }
        if live > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if tty {
        eprintln!();
    }
    if let Some(m) = CURRENT.get() {
        *m.lock().unwrap() = None;
    }
    let mut failed = 0;
    for (n, j) in jobs {
        match j.join() {
            Ok(r) => {
                let what = if r.test { "Simulated" } else { "Burned" };
                let v = if r.verified.is_some() { ", verify OK" } else { "" };
                writeln!(out, "{what:<10} {n}: {} blocks in {:.1}s{v}", r.plan.blocks, r.elapsed.as_secs_f64())?;
            }
            Err(e) => {
                failed += 1;
                writeln!(out, "Failed     {n}: {e}")?;
            }
        }
    }
    if failed > 0 {
        return Err(format!("{failed} of the drives failed").into());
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

pub struct AudioArgs {
    pub gap: f64,
    pub cd_text: bool,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub mcn: Option<String>,
}

fn mmss(blocks: u64) -> String {
    format!("{:02}:{:02}.{:02}", blocks / 4500, blocks / 75 % 60, blocks % 75 * 100 / 75)
}

/// One track per audio file.
pub fn audio<T: ScsiTransport + 'static>(
    d: Drive<T>,
    files: &[std::path::PathBuf],
    a: &AudioArgs,
    cd: &crate::CdArgs,
    out: &mut dyn Write,
) -> Res {
    use burno_core::cdburn::{CdLayout, CdTrack, TrackKind};
    use burno_core::cdtext::{self, CdText};
    if !(0.0..=600.0).contains(&a.gap) {
        return Err("--gap must be 0 to 600 seconds".into());
    }
    let gap = (a.gap * 75.0).round() as u32;
    let mut layout = CdLayout { mcn: a.mcn.clone(), ..Default::default() };
    let mut text = CdText::new(1);
    let mut album: (Option<String>, Option<String>) = (None, None);
    for (i, f) in files.iter().enumerate() {
        let af = burno_audio::decode::open(f).map_err(|e| format!("{}: {e}", f.display()))?;
        let tno = i as u8 + 1;
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        text.set(cdtext::TITLE, tno, af.tags.title.as_deref().unwrap_or(&stem));
        if let Some(p) = &af.tags.artist {
            text.set(cdtext::PERFORMER, tno, p);
        }
        album.0 = album.0.or(af.tags.album.clone());
        album.1 = album.1.or(af.tags.album_artist.clone()).or(af.tags.artist.clone());
        let mut t = CdTrack::new(TrackKind::Audio, af.source);
        t.pregap = if i == 0 { 150 } else { gap };
        layout.tracks.push(t);
    }
    if let Some(t) = a.title.clone().or(album.0) {
        text.set(cdtext::TITLE, 0, &t);
    }
    if let Some(p) = a.performer.clone().or(album.1) {
        text.set(cdtext::PERFORMER, 0, &p);
    }
    if a.cd_text {
        layout.cd_text = Some(text);
    }
    burn_layout(d, layout, cd.options(cd.verify_offset.is_some()), cd.dry_run, out)
}

/// Burn a .cue sheet (with its BIN / audio files).
pub fn burn_cue<T: ScsiTransport + 'static>(
    d: Drive<T>,
    cue: &Path,
    o: burno_core::burn::BurnOptions,
    dry_run: bool,
    out: &mut dyn Write,
) -> Res {
    let c = burno_audio::CueFile::load(cue)?;
    for w in &c.warnings {
        eprintln!("warning: {w}");
    }
    let dir = cue.parent().unwrap_or(Path::new("."));
    let layout = c.layout(dir)?;
    burn_layout(d, layout, o, dry_run, out)
}

/// Burn a CloneCD, MDS or NRG image (first session, SAO/TAO like a cue).
pub fn burn_image<T: ScsiTransport + 'static>(
    d: Drive<T>,
    p: &Path,
    o: burno_core::burn::BurnOptions,
    dry_run: bool,
    out: &mut dyn Write,
) -> Res {
    let img = std::sync::Arc::new(burno_image::cd::DiscImage::open(p)?);
    for w in &img.warnings {
        eprintln!("warning: {w}");
    }
    img.check()?;
    if img.has_sub() {
        eprintln!("warning: the image's sub-channel data is not written (RAW write mode is not supported yet)");
    }
    burn_layout(d, img.layout()?, o, dry_run, out)
}

fn burn_layout<T: ScsiTransport + 'static>(
    mut d: Drive<T>,
    layout: burno_core::cdburn::CdLayout,
    o: burno_core::burn::BurnOptions,
    dry_run: bool,
    out: &mut dyn Write,
) -> Res {
    let plan = d.plan_cd(&layout, &o)?;
    let total: u64 = plan.tracks.iter().map(|t| t.length as u64 + (t.start - t.pregap_start) as u64).sum();
    writeln!(
        out,
        "Plan       CD {}: {} tracks, {} total, {} free on {}",
        if plan.tao { "TAO" } else { "SAO" },
        plan.tracks.len(),
        mmss(total),
        mmss(plan.free as u64),
        crate::medium(plan.profile)
    )?;
    let title =
        |n: u8| layout.cd_text.as_ref().and_then(|t| t.get(burno_core::cdtext::TITLE, n).map(|s| format!("  \"{s}\"")));
    if let Some(t) = title(0) {
        writeln!(out, "Album     {t}")?;
    }
    for (t, p) in layout.tracks.iter().zip(&plan.tracks) {
        let kind = match t.kind {
            burno_core::cdburn::TrackKind::Audio => "audio",
            burno_core::cdburn::TrackKind::Mode1 => "data ",
            burno_core::cdburn::TrackKind::Mode2 => "mode2",
        };
        let pg = (p.start - p.pregap_start) as u64;
        let gap = if pg > 0 { format!("  (gap {})", mmss(pg)) } else { String::new() };
        writeln!(
            out,
            "Track {:02}   {kind}  {}{}{gap}",
            p.number,
            mmss(p.length as u64),
            title(p.number).unwrap_or_default()
        )?;
    }
    if plan.cd_text {
        writeln!(out, "CD-Text    yes")?;
    }
    if dry_run {
        return Ok(());
    }
    let ox = one_x(&mut d);
    let job = Job::spawn(move |ctx| d.burn_cd(&layout, &o, ctx));
    let r = run_job(job, ox)?;
    let what = if r.test { "Simulated" } else { "Burned" };
    writeln!(out, "{what:<10} {} tracks in {:.1}s", r.plan.tracks.len(), r.elapsed.as_secs_f64())?;
    for (n, dg) in &r.verified {
        writeln!(out, "Verify     track {n:02} OK")?;
        print_digests(dg, out)?;
    }
    Ok(())
}
