use super::*;
use burno_core::cdtext::{PERFORMER, TITLE};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("burno-cd-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Mode 1 data 0..450, audio 2 (index 0 at 450, index 1 at 600, ISRC, pre-emphasis), audio 3 at 900 (copy), lead-out 1200.
fn disc() -> CdDisc {
    let mut t1 = track(1, 0, false, 1);
    t1.length = 450;
    let mut t2 = track(2, 600, true, 0);
    t2.index0 = Some(450);
    t2.isrc = Some("USABC2600001".into());
    t2.pre_emphasis = true;
    let mut t3 = track(3, 900, true, 0);
    t3.copy = true;
    let mut tracks = vec![t1, t2, t3];
    lengths(&mut tracks, 1200);
    let mut ct = CdText::new(1);
    ct.set(TITLE, 0, "Album");
    ct.set(PERFORMER, 0, "Band");
    ct.set(TITLE, 2, "Song");
    CdDisc { tracks, lead_out: 1200, mcn: Some("0123456789012".into()), cd_text: Some(ct) }
}

fn sector_at(lba: u32) -> ([u8; RAW], [u8; SUB]) {
    let s = if lba < 450 {
        let d: Vec<u8> = (0..2048u32).map(|i| (i ^ lba.wrapping_mul(7)) as u8).collect();
        sector::mode1(lba as i32, &d)
    } else {
        let mut a = [0u8; RAW];
        a.iter_mut().enumerate().for_each(|(i, b)| *b = (i as u32 * 3 + lba) as u8);
        a
    };
    let mut q = [0u8; SUB];
    q.iter_mut().enumerate().for_each(|(i, b)| *b = (i as u32 ^ lba.wrapping_mul(13)) as u8);
    (s, q)
}

fn write(dir: &Path, name: &str, fmt: Format, sub: bool) -> PathBuf {
    let p = dir.join(name);
    let d = disc();
    let mut w = ImageWriter::create(&p, fmt, &d, sub).unwrap();
    for l in 0..1200 {
        let (s, q) = sector_at(l);
        w.write(&s, Some(&q)).unwrap();
    }
    w.finish(&d).unwrap();
    p
}

fn same_sectors(img: &Arc<DiscImage>, sub: bool) {
    let mut r = img.reader();
    for l in 0..1200u32 {
        let (s, q) = r.read(l as i64).unwrap();
        let (es, eq) = sector_at(l);
        assert!(s == es, "sector {l} differs");
        if sub {
            assert_eq!(q, Some(eq), "sub {l}");
        }
    }
}

fn starts(d: &CdDisc) -> Vec<(u8, u32, bool, u8, bool, bool)> {
    d.tracks.iter().map(|t| (t.number, t.start, t.audio, t.mode, t.copy, t.pre_emphasis)).collect()
}

#[test]
fn ccd_round_trip() {
    let dir = tmp("ccd");
    let p = write(&dir, "a.ccd", Format::Ccd, true);
    let text = std::fs::read_to_string(&p).unwrap();
    for want in
        ["[CloneCD]", "Version=3", "TocEntries=6", "Point=0xa0", "Point=0xa2", "PLBA=1200", "CATALOG=0123456789012"]
    {
        assert!(text.contains(want), "{want} missing");
    }
    let img = Arc::new(DiscImage::open(&p).unwrap());
    img.check().unwrap();
    assert_eq!(img.disc.tracks, disc().tracks);
    assert_eq!(img.disc.lead_out, 1200);
    assert_eq!(img.disc.mcn.as_deref(), Some("0123456789012"));
    assert_eq!(img.disc.title(2), Some("Song"));
    assert!(img.has_sub());
    same_sectors(&img, true);
}

#[test]
fn mds_round_trip_and_layout() {
    let dir = tmp("mds");
    let p = write(&dir, "a.mds", Format::Mds, true);
    let b = std::fs::read(&p).unwrap();
    // libmirage MDS_Header / MDS_SessionBlock / MDS_TrackBlock offsets
    assert_eq!(&b[..16], b"MEDIA DESCRIPTOR");
    assert_eq!(u32::from_le_bytes(b[80..84].try_into().unwrap()), 88);
    assert_eq!(b[88 + 10], 6); // A0, A1, A2 + 3 tracks
    let t2 = 112 + 4 * 80;
    assert_eq!(b[t2], 0xA9);
    assert_eq!(b[t2 + 1], 0x08);
    assert_eq!(b[t2 + 4], 2);
    assert_eq!(u16::from_le_bytes([b[t2 + 16], b[t2 + 17]]), 2448);
    assert_eq!(u32::from_le_bytes(b[t2 + 36..t2 + 40].try_into().unwrap()), 600);
    assert_eq!(u64::from_le_bytes(b[t2 + 40..t2 + 48].try_into().unwrap()), 600 * 2448);
    assert_eq!(std::fs::metadata(p.with_extension("mdf")).unwrap().len(), 1200 * 2448);
    let img = Arc::new(DiscImage::open(&p).unwrap());
    img.check().unwrap();
    assert_eq!(starts(&img.disc), starts(&disc()));
    // track 2's index 0 area is its declared pregap (extra block) and stays stored in the MDF
    let xo = u32::from_le_bytes(b[t2 + 12..t2 + 16].try_into().unwrap()) as usize;
    assert_eq!(u32::from_le_bytes(b[xo..xo + 4].try_into().unwrap()), 150);
    assert_eq!(u32::from_le_bytes(b[xo + 4..xo + 8].try_into().unwrap()), 300);
    assert_eq!(img.disc.tracks[0].length, 450);
    assert_eq!(img.disc.tracks[1].index0, Some(450));
    assert_eq!(img.disc.lead_out, 1200);
    same_sectors(&img, true);
    // Alcohol-style image without pregap data: the gap reads as silence
    let mut b2 = b.clone();
    b2[t2 + 40..t2 + 48].copy_from_slice(&(450u64 * 2448).to_le_bytes());
    std::fs::write(&p, &b2).unwrap();
    let img = Arc::new(DiscImage::open(&p).unwrap());
    let (raw, _) = img.reader().read(500).unwrap();
    assert!(raw.iter().all(|&x| x == 0));
}

#[test]
fn nrg_round_trip_and_layout() {
    let dir = tmp("nrg");
    let p = write(&dir, "a.nrg", Format::Nrg, false);
    let b = std::fs::read(&p).unwrap();
    assert_eq!(&b[b.len() - 12..b.len() - 8], b"NER5");
    let at = u64::from_be_bytes(b[b.len() - 8..].try_into().unwrap()) as usize;
    assert_eq!(at, 1200 * RAW);
    assert_eq!(&b[at..at + 4], b"CUEX");
    let cue_len = u32::from_be_bytes(b[at + 4..at + 8].try_into().unwrap()) as usize;
    assert_eq!(cue_len, 8 * 8); // lead-in, 3 × (index 0, 1), lead-out
    assert_eq!(&b[at + 8..at + 16], &[0x41, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0x6A]);
    let dao = at + 8 + cue_len;
    assert_eq!(&b[dao..dao + 4], b"DAOX");
    let d = dao + 8;
    assert_eq!(&b[d + 4..d + 17], b"0123456789012");
    let blk2 = d + 22 + 42;
    assert_eq!(&b[blk2..blk2 + 12], b"USABC2600001");
    assert_eq!(u16::from_be_bytes([b[blk2 + 12], b[blk2 + 13]]), 2352);
    assert_eq!(b[blk2 + 14], 0x07);
    let off = |i: usize| u64::from_be_bytes(b[blk2 + 18 + i * 8..blk2 + 26 + i * 8].try_into().unwrap());
    assert_eq!((off(0), off(1), off(2)), (450 * 2352, 600 * 2352, 900 * 2352));
    let img = Arc::new(DiscImage::open(&p).unwrap());
    img.check().unwrap();
    assert_eq!(img.disc.tracks, disc().tracks);
    assert_eq!(img.disc.mcn.as_deref(), Some("0123456789012"));
    assert_eq!(img.disc.title(0), Some("Album"));
    assert!(!img.has_sub());
    same_sectors(&img, false);
    // with sub-channel: mode codes 0x0F/0x10, 2448-byte sectors
    let p2 = write(&dir, "b.nrg", Format::Nrg, true);
    let img2 = Arc::new(DiscImage::open(&p2).unwrap());
    assert_eq!(img2.extents[0].stride, 2448);
    same_sectors(&img2, true);
}

#[test]
fn convert_and_burn_layout() {
    let dir = tmp("conv");
    let nrg = Arc::new(DiscImage::open(&write(&dir, "a.nrg", Format::Nrg, true)).unwrap());
    let files = convert(&nrg, &dir.join("b.ccd"), Format::Ccd, true, |_, _| {}).unwrap();
    assert_eq!(files.len(), 3);
    let ccd = Arc::new(DiscImage::open(&dir.join("b.ccd")).unwrap());
    assert_eq!(ccd.disc.tracks, nrg.disc.tracks);
    same_sectors(&ccd, true);
    convert(&ccd, &dir.join("c.cue"), Format::Cue, false, |_, _| {}).unwrap();
    let bin = std::fs::read(dir.join("c.bin")).unwrap();
    assert_eq!(bin.len(), 1200 * RAW);
    assert!(bin[600 * RAW..601 * RAW] == sector_at(600).0);
    let cue = std::fs::read_to_string(dir.join("c.cue")).unwrap();
    assert!(cue.contains("INDEX 00 00:06:00") && cue.contains("FLAGS PRE") && cue.contains("FLAGS DCP"), "{cue}");
    // burn layout: native block sizes, pregap from the image
    let l = ccd.layout().unwrap();
    assert_eq!(l.tracks.len(), 3);
    assert_eq!((l.tracks[1].pregap, l.tracks[1].pregap_in_source), (150, 150));
    assert_eq!(l.tracks[0].source.len_bytes(), 450 * 2048);
    let mut a = Vec::new();
    l.tracks[1].source.open().unwrap().read_to_end(&mut a).unwrap();
    assert_eq!(a.len(), 450 * RAW);
    assert!(a[..RAW] == sector_at(450).0 && a[449 * RAW..] == sector_at(899).0);
    let mut d = Vec::new();
    l.tracks[0].source.open().unwrap().read_to_end(&mut d).unwrap();
    assert!(d[2048 * 5..2048 * 6] == sector_at(5).0[16..2064]);
    // ISO only from a data-first disc
    assert!(convert(&ccd, &dir.join("x.iso"), Format::Iso, false, |_, _| {}).is_ok());
    assert_eq!(std::fs::metadata(dir.join("x.iso")).unwrap().len(), 450 * 2048);
    let iso = Arc::new(DiscImage::open(&dir.join("x.iso")).unwrap());
    let (s, _) = iso.reader().read(7).unwrap();
    assert!(s == sector_at(7).0);
}

#[test]
fn nrg_old_and_tao() {
    let dir = tmp("old");
    // v1 DAO: one Mode 1 track stored as 2048-byte user data (mode 0x00), CUES in MSF
    let data: Vec<u8> = (0..20 * 2048u32).map(|i| (i % 251) as u8).collect();
    let mut f = data.clone();
    let at = f.len() as u32;
    let chunk = |f: &mut Vec<u8>, id: &[u8; 4], d: &[u8]| {
        f.extend_from_slice(id);
        f.extend_from_slice(&(d.len() as u32).to_be_bytes());
        f.extend_from_slice(d);
    };
    let cues = [
        0x41, 0, 0, 0, 0, 0, 0, 0, 0x41, 1, 0, 0, 0, 0, 0, 0, 0x41, 1, 1, 0, 0, 0, 2, 0, 0x41, 0xAA, 1, 0, 0, 0, 2, 20,
    ];
    chunk(&mut f, b"CUES", &cues);
    let mut dao = vec![0u8; 22];
    dao[20] = 1;
    dao[21] = 1;
    let mut blk = vec![0u8; 30];
    blk[12..14].copy_from_slice(&2048u16.to_be_bytes());
    blk[14] = 0x00;
    blk[22..26].copy_from_slice(&0u32.to_be_bytes());
    blk[26..30].copy_from_slice(&(20 * 2048u32).to_be_bytes());
    dao.extend_from_slice(&blk);
    chunk(&mut f, b"DAOI", &dao);
    chunk(&mut f, b"END!", &[]);
    f.extend_from_slice(b"NERO");
    f.extend_from_slice(&at.to_be_bytes());
    let p = dir.join("old.nrg");
    std::fs::write(&p, &f).unwrap();
    let img = Arc::new(DiscImage::open(&p).unwrap());
    assert_eq!(img.disc.tracks[0].start, 0);
    assert_eq!(img.disc.lead_out, 20);
    let (s, _) = img.reader().read(3).unwrap();
    assert!(s == sector::mode1(3, &data[3 * 2048..4 * 2048]));
    // v2 TAO: two audio tracks via ETN2
    let mut f = vec![1u8; 10 * RAW];
    f.extend(vec![2u8; 5 * RAW]);
    let at = f.len() as u64;
    let mut etn = Vec::new();
    for (off, n, lba) in [(0u64, 10u64, 0u32), (10 * RAW as u64, 5, 160)] {
        etn.extend_from_slice(&off.to_be_bytes());
        etn.extend_from_slice(&(n * RAW as u64).to_be_bytes());
        etn.extend_from_slice(&[0, 0, 0, 0x07]);
        etn.extend_from_slice(&lba.to_be_bytes());
        etn.extend_from_slice(&[0; 8]);
    }
    chunk(&mut f, b"ETN2", &etn);
    chunk(&mut f, b"SINF", &2u32.to_be_bytes());
    chunk(&mut f, b"END!", &[]);
    f.extend_from_slice(b"NER5");
    f.extend_from_slice(&at.to_be_bytes());
    let p = dir.join("tao.nrg");
    std::fs::write(&p, &f).unwrap();
    let img = Arc::new(DiscImage::open(&p).unwrap());
    assert_eq!(img.disc.tracks.iter().map(|t| (t.start, t.length)).collect::<Vec<_>>(), vec![(0, 160), (160, 5)]);
    let mut r = img.reader();
    assert_eq!(r.read(9).unwrap().0, [1u8; RAW]);
    assert_eq!(r.read(100).unwrap().0, [0u8; RAW]); // gap between TAO tracks: not stored
    assert_eq!(r.read(161).unwrap().0, [2u8; RAW]);
}

#[test]
fn rejects_bad_images() {
    let dir = tmp("bad");
    let p = dir.join("x.nrg");
    std::fs::write(&p, b"not an image at all").unwrap();
    assert!(DiscImage::open(&p).is_err());
    let p = dir.join("x.mds");
    std::fs::write(&p, vec![0u8; 100]).unwrap();
    assert!(DiscImage::open(&p).is_err());
    let p = write(&dir, "t.ccd", Format::Ccd, false);
    std::fs::OpenOptions::new().write(true).open(p.with_extension("img")).unwrap().set_len(1000 * RAW as u64).unwrap();
    assert!(DiscImage::open(&p).is_err(), "short IMG");
    let p = write(&dir, "t.mds", Format::Mds, false);
    std::fs::OpenOptions::new().write(true).open(p.with_extension("mdf")).unwrap().set_len(1000 * RAW as u64).unwrap();
    assert!(DiscImage::open(&p).unwrap().check().is_err(), "short MDF");
    // ISO from an audio-first disc is refused
    let mut d = disc();
    d.tracks.remove(0);
    assert!(ImageWriter::create(&dir.join("a.iso"), Format::Iso, &d, false).is_err());
}
