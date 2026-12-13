//! M9 commands: `rip` (audio tracks to WAV/FLAC with AccurateRip), `dump` (BIN/CUE[/SUB]) and `copy`.

use crate::ops::{one_x, run_job};
use crate::Res;
use burno_audio::accuraterip::{self, ArCrc, ArResult, ArToc};
use burno_audio::encode::{self, Format, TrackTags, WavWriter};
use burno_audio::Tags;
use burno_core::job::{Ctx, Job};
use burno_core::rip::{CdDisc, RipOptions, RipStats};
use burno_core::{Drive, MmcError, ScsiTransport};
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

pub struct RipArgs {
    pub format: Format,
    /// `None` = look it up in the AccurateRip drive database.
    pub offset: Option<i32>,
    pub tracks: Vec<u8>,
    pub c2: bool,
    pub retries: u8,
    pub accuraterip: bool,
    pub speed: Option<f64>,
}

fn file_name(disc: &CdDisc, n: u8, ext: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
            .collect::<String>()
            .trim()
            .trim_end_matches('.')
            .to_string()
    };
    match disc.title(n) {
        Some(t) if !clean(t).is_empty() => format!("{n:02} - {}.{ext}", clean(t)),
        _ => format!("Track {n:02}.{ext}"),
    }
}

fn mmss(blocks: u32) -> String {
    format!("{:02}:{:02}.{:02}", blocks / 4500, blocks / 75 % 60, blocks % 75)
}

/// Read offset for this drive from AccurateRip's drive list (network), or `None`.
fn lookup_offset<T: ScsiTransport>(d: &mut Drive<T>) -> Option<i32> {
    let q = d.inquiry().ok()?;
    #[cfg(feature = "net")]
    {
        let db = accuraterip::fetch("http://www.accuraterip.com/accuraterip/DriveOffsets.bin").ok()??;
        accuraterip::find_offset(&accuraterip::parse_offsets(&db), &q.vendor, &q.product)
    }
    #[cfg(not(feature = "net"))]
    {
        let _ = q;
        None
    }
}

struct Ripped {
    number: u8,
    path: PathBuf,
    crc: ArCrc,
    stats: RipStats,
}

pub fn rip<T: ScsiTransport + 'static>(mut d: Drive<T>, dir: &Path, a: RipArgs, out: &mut dyn Write) -> Res {
    let disc = d.cd_disc(&Ctx::default())?;
    if disc.audio().next().is_none() {
        return Err("no audio tracks on this disc".into());
    }
    let mut log = String::new();
    let mut say = |out: &mut dyn Write, s: String| -> Res {
        writeln!(out, "{s}")?;
        log.push_str(&s);
        log.push('\n');
        Ok(())
    };
    let q = d.inquiry()?;
    say(out, format!("Drive      {} {} {}", q.vendor.trim(), q.product.trim(), q.revision.trim()))?;
    let offset = match a.offset {
        Some(o) => o,
        None => match lookup_offset(&mut d) {
            Some(o) => {
                say(out, format!("Offset     {o:+} (AccurateRip drive database)"))?;
                o
            }
            None => {
                eprintln!("warning: drive not in the AccurateRip offset list (or offline); using 0, pass --offset N");
                0
            }
        },
    };
    if a.offset.is_some() {
        say(out, format!("Offset     {offset:+}"))?;
    }
    if let (Some(t), p) = (disc.title(0), disc.performer(0)) {
        say(out, format!("Album      \"{t}\"{}", p.map(|p| format!(" by {p}")).unwrap_or_default()))?;
    }
    if let Some(m) = &disc.mcn {
        say(out, format!("MCN        {m}"))?;
    }
    let ar = ArToc::from_disc(&disc);
    let ar_n = ar.starts.len();
    let audio: Vec<_> = disc.audio().filter(|t| a.tracks.is_empty() || a.tracks.contains(&t.number)).cloned().collect();
    if audio.is_empty() {
        return Err("none of the requested tracks is an audio track".into());
    }
    std::fs::create_dir_all(dir)?;
    let bounds = (0, disc.first_session_end());
    let opts = RipOptions { offset, c2: a.c2, retries: a.retries, speed_x: a.speed };
    let total = disc.audio().count() as u8;
    let (fmt, dir2, disc2) = (a.format, dir.to_path_buf(), disc.clone());
    let ar_index =
        |n: u8| disc.tracks.iter().filter(|t| t.session == disc.tracks[0].session).position(|t| t.number == n);
    let idx: Vec<Option<usize>> = audio.iter().map(|t| ar_index(t.number)).collect();
    let ox = one_x(&mut d);
    if let Some(x) = a.speed {
        let prof = d.current_profile()?;
        d.set_speed(prof, Some(x), None)?;
    }
    let job = Job::spawn(move |ctx| {
        let mut done = Vec::new();
        for (t, i) in audio.iter().zip(idx) {
            let path = dir2.join(file_name(&disc2, t.number, fmt.ext()));
            let tags = TrackTags {
                tags: Tags {
                    title: disc2.title(t.number).map(str::to_string),
                    artist: disc2.performer(t.number).or(disc2.performer(0)).map(str::to_string),
                    album: disc2.title(0).map(str::to_string),
                    album_artist: disc2.performer(0).map(str::to_string),
                },
                track: t.number,
                tracks: total,
                isrc: t.isrc.clone(),
            };
            let mut crc = ArCrc::new(i.map_or(0, |i| i + 1), ar_n, t.length * 588);
            let tmp = dir2.join(format!(".burno-rip-{:02}.pcm", t.number));
            let stats = match fmt {
                Format::Wav => {
                    let mut w = WavWriter::create(&path, &tags)?;
                    let st = d.rip_audio(t.start, t.length, bounds, &opts, ctx, |b| {
                        crc.update(b);
                        Ok(w.write(b)?)
                    })?;
                    w.finish()?;
                    st
                }
                Format::Flac => {
                    let mut w = BufWriter::new(File::create(&tmp)?);
                    let st = d.rip_audio(t.start, t.length, bounds, &opts, ctx, |b| {
                        crc.update(b);
                        Ok(w.write_all(b)?)
                    })?;
                    w.flush()?;
                    drop(w);
                    let r = BufReader::new(File::open(&tmp)?);
                    let e = encode::write_flac(&path, r, t.length as u64 * 2352, &tags);
                    let _ = std::fs::remove_file(&tmp);
                    e?;
                    st
                }
            };
            done.push(Ripped { number: t.number, path, crc, stats });
        }
        Ok::<_, MmcError>(done)
    });
    let done = run_job(job, ox)?;
    let db: Option<Vec<accuraterip::ArPressing>> = if a.accuraterip {
        #[cfg(feature = "net")]
        {
            match accuraterip::fetch(&ar.url()) {
                Ok(Some(b)) => Some(accuraterip::parse_db(&b)),
                Ok(None) => Some(Vec::new()),
                Err(e) => {
                    eprintln!("warning: AccurateRip lookup failed: {e}");
                    None
                }
            }
        }
        #[cfg(not(feature = "net"))]
        None
    } else {
        None
    };
    let mut accurate = 0;
    for r in &done {
        let t = disc.track(r.number).unwrap();
        let i = disc.tracks.iter().filter(|x| x.session == disc.tracks[0].session).position(|x| x.number == r.number);
        let arr = match (&db, i) {
            (Some(db), Some(i)) => match accuraterip::check(db, &ar, i + 1, &r.crc) {
                ArResult::Match { confidence, version } => {
                    accurate += 1;
                    format!("AccurateRip v{version} OK (confidence {confidence})")
                }
                ArResult::NoMatch { best_confidence } => {
                    format!("AccurateRip MISMATCH (disc confidence {best_confidence})")
                }
                ArResult::NotPresent => "not in AccurateRip".into(),
            },
            _ => format!("AR v1 {:08X} v2 {:08X}", r.crc.v1, r.crc.v2),
        };
        let name = r.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        say(out, format!("Track {:02}   {}  {name}  {arr}", r.number, mmss(t.length)))?;
        if !r.stats.recovered.is_empty() {
            say(out, format!("           {} sector(s) re-read clean", r.stats.recovered.len()))?;
        }
        if !r.stats.suspect.is_empty() {
            say(
                out,
                format!("           {} sector(s) still C2-flagged: {:?}", r.stats.suspect.len(), r.stats.suspect),
            )?;
        }
    }
    if db.as_ref().is_some_and(|d| d.is_empty()) {
        say(out, "AccurateRip disc not in the database".into())?;
    } else if db.is_some() {
        say(out, format!("AccurateRip {accurate} of {} tracks accurate", done.len()))?;
    }
    say(out, format!("Ripped     {} tracks to {}", done.len(), dir.display()))?;
    std::fs::write(dir.join("rip.log"), log)?;
    Ok(())
}

/// BIN/CUE (+ CloneCD-style .sub) of the first session.
pub fn dump<T: ScsiTransport + 'static>(
    mut d: Drive<T>,
    image: &Path,
    sub: bool,
    retries: u8,
    skip_errors: bool,
    out: &mut dyn Write,
) -> Res {
    use burno_image::cd::{Format as ImgFormat, ImageWriter};
    let fmt = ImgFormat::from_path(image).ok_or("output must end in .cue, .ccd, .mds, .nrg or .iso")?;
    let disc = d.cd_disc(&Ctx::default())?;
    if disc.tracks.is_empty() {
        return Err("no tracks on this disc".into());
    }
    let s0 = disc.tracks[0].session;
    if disc.tracks.iter().any(|t| t.session != s0) {
        eprintln!("warning: only session {s0} goes into the image; later sessions are left out");
    }
    if sub && !fmt.sub() {
        eprintln!("warning: {} cannot hold sub-channel data; --sub ignored", fmt.name());
    }
    let end = disc.first_session_end();
    let ox = one_x(&mut d);
    let w = ImageWriter::create(image, fmt, &disc, sub)?;
    let (disc2, read_sub) = (disc.clone(), sub && fmt.sub());
    let job = Job::spawn(move |ctx| {
        let mut w = w;
        let r = d.dump_raw(0, end, read_sub, retries, skip_errors, ctx, |_, m, s| Ok(w.write(m, s)?));
        match r {
            Ok(st) => Ok((st, w.finish(&disc2)?)),
            Err(e) => {
                w.discard();
                Err(e)
            }
        }
    });
    let (st, files) = match run_job(job, ox) {
        Ok(s) => s,
        Err(e) => return Err(format!("{e} (partial image removed)").into()),
    };
    writeln!(
        out,
        "Dumped     {} sectors ({} tracks) as {}",
        st.blocks,
        disc.tracks.iter().filter(|t| t.session == s0).count(),
        fmt.name()
    )?;
    for f in files {
        writeln!(out, "           {}", f.display())?;
    }
    if !st.bad.is_empty() {
        writeln!(out, "Bad blocks {} zero-filled: {:?}", st.bad.len(), &st.bad[..st.bad.len().min(20)])?;
    }
    Ok(())
}

/// `burno convert`: any CD image (cue, ccd, mds, nrg, iso) to another format.
pub fn convert(input: &Path, output: &Path, sub: bool, out: &mut dyn Write) -> Res {
    use burno_image::cd::{self, Format as ImgFormat};
    let fmt = ImgFormat::from_path(output).ok_or("output must end in .cue, .ccd, .mds, .nrg or .iso")?;
    let img = std::sync::Arc::new(open_image(input)?);
    for w in &img.warnings {
        eprintln!("warning: {w}");
    }
    if sub && !img.has_sub() {
        eprintln!("warning: the source image has no sub-channel data");
    }
    let files = cd::convert(&img, output, fmt, sub, |_, _| {})?;
    writeln!(out, "Converted  {} sectors ({} tracks) to {}", img.end(), img.disc.tracks.len(), fmt.name())?;
    for f in files {
        writeln!(out, "           {}", f.display())?;
    }
    Ok(())
}

/// Open a CD image of any supported type (CUE sheets through `burno-audio`).
pub fn open_image(p: &Path) -> Result<burno_image::cd::DiscImage, Box<dyn std::error::Error>> {
    let cue = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cue"));
    Ok(if cue { burno_audio::CueFile::load(p)?.disc_image(p)? } else { burno_image::cd::DiscImage::open(p)? })
}

/// Disc-to-disc copy through a temporary image: BIN/CUE for CDs with audio or several tracks,
/// ISO otherwise. Same drive: the source is ejected and a blank disc is awaited.
pub fn copy<P: burno_core::transport::Platform>(
    p: &P,
    src: &str,
    dst: &str,
    cd: &crate::CdArgs,
    keep: Option<&Path>,
    out: &mut dyn Write,
) -> Res
where
    P::Transport: 'static,
{
    let sid = crate::resolve(p, src)?;
    let did = crate::resolve(p, dst)?;
    let mut d = crate::open(p, &sid)?;
    let profile = d.current_profile()?;
    let cd_like = burno_core::config::family(profile) == burno_core::config::Family::Cd;
    let toc = if cd_like { Some(d.read_toc()?) } else { None };
    let tracks = toc.as_ref().map(|t| t.tracks().count()).unwrap_or(1);
    let audio = toc.as_ref().is_some_and(|t| t.tracks().any(|e| e.control & 4 == 0));
    let tmpdir = std::env::temp_dir().join(format!("burno-copy-{}", std::process::id()));
    let base = keep.map(Path::to_path_buf).unwrap_or_else(|| tmpdir.join("copy"));
    if let Some(parent) = base.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let as_cue = cd_like && (audio || tracks > 1);
    let image = if as_cue {
        let cue = base.with_extension("cue");
        dump(d, &cue, false, 3, false, out)?;
        cue
    } else {
        let iso = base.with_extension("iso");
        crate::ops::read(d, &iso, burno_core::read::ReadOptions::default(), out)?;
        iso
    };
    if sid == did {
        let mut d = crate::open(p, &sid)?;
        let _ = d.eject();
        eprintln!("Insert a blank disc into {} and press Enter (Ctrl-C to stop)...", did.name);
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
    }
    let w = crate::open(p, &did)?;
    let r = if as_cue {
        crate::ops::burn_cue(w, &image, cd.options(true), cd.dry_run, out)
    } else {
        crate::ops::burn(w, std::slice::from_ref(&image), &crate::FsArgs::default(), cd.options(true), cd.dry_run, out)
    };
    if keep.is_none() {
        let _ = std::fs::remove_dir_all(&tmpdir);
    } else {
        writeln!(out, "Image      kept at {}", image.display())?;
    }
    r
}
