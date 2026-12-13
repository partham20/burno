use burno_fs::iso9660::{build, MAX_EXTENT};
use burno_fs::reader::{open, read_file, walk};
use burno_fs::time::DateTime;
use burno_fs::{BiosBoot, BootOptions, Dir, IsoOptions};
use std::io::{Cursor, Read};

fn opts() -> IsoOptions {
    IsoOptions { volume_id: "Test Disc".into(), now: DateTime::from_unix(1_765_000_000), ..Default::default() }
}

fn image(root: &Dir, o: &IsoOptions) -> (Vec<u8>, burno_fs::IsoImage) {
    let img = build(root, o).unwrap();
    let mut v = Vec::new();
    img.write_to(&mut v).unwrap();
    assert_eq!(v.len() as u64, img.len_bytes());
    (v, img)
}

fn sample() -> Dir {
    let mut d = Dir::new();
    d.add_bytes("readme.txt", b"hello".to_vec()).unwrap();
    d.add_bytes("Reports/Report 2026 (final).pdf", vec![7u8; 5000]).unwrap();
    d.add_bytes("docs/a-b.txt", b"one".to_vec()).unwrap();
    d.add_bytes("docs/a_b.txt", b"two".to_vec()).unwrap();
    d.add_bytes("empty.bin", Vec::new()).unwrap();
    let mut p = String::new();
    for i in 0..10 {
        p.push_str(&format!("level{i}/"));
    }
    d.add_bytes(&format!("{p}deep.txt"), b"deep".to_vec()).unwrap();
    for i in 0..300 {
        d.add_bytes(&format!("many/file number {i:03}.dat"), vec![i as u8; i]).unwrap();
    }
    d
}

#[test]
fn joliet_and_primary_trees_round_trip() {
    let root = sample();
    let (v, img) = image(&root, &opts());
    assert_eq!(img.files, 306);
    let mut c = Cursor::new(&v);

    let vol = open(&mut c, true).unwrap();
    assert!(vol.joliet);
    assert_eq!(vol.volume_id, "TEST_DISC");
    assert_eq!(vol.sectors, img.sectors);
    let all = walk(&mut c, &vol).unwrap();
    let files: Vec<_> = all.iter().filter(|e| !e.is_dir).collect();
    assert_eq!(files.len(), 306);
    for e in &files {
        let burno_fs::Node::File(f) = root.get(&e.path).unwrap_or_else(|| panic!("{} not in tree", e.path)) else {
            panic!()
        };
        let burno_fs::Content::Mem(m) = &f.content else { panic!() };
        assert_eq!(&read_file(&mut c, e).unwrap(), m.as_ref(), "{}", e.path);
    }
    // Joliet keeps names as given.
    assert!(all.iter().any(|e| e.path == "Reports/Report 2026 (final).pdf"));

    let vol = open(&mut c, false).unwrap();
    assert!(!vol.joliet);
    let prim = walk(&mut c, &vol).unwrap();
    let names: Vec<_> = prim.iter().map(|e| e.path.as_str()).collect();
    assert!(names.contains(&"README.TXT"));
    assert!(names.contains(&"REPORTS/REPORT_2026__FINAL_.PDF"));
    assert!(names.contains(&"DOCS/A_B.TXT"));
    assert!(names.iter().any(|n| n.ends_with("A_B~1.TXT")));
    assert_eq!(prim.iter().filter(|e| !e.is_dir).count(), 306);
    assert!(names.iter().any(|n| n.ends_with("/DEEP.TXT")));
}

#[test]
fn reproducible_and_streamed_in_small_reads() {
    let root = sample();
    let o = opts();
    let (a, img) = image(&root, &o);
    let (b, _) = image(&root, &o);
    assert_eq!(a, b);
    let mut r = img.reader();
    let mut c = Vec::new();
    let mut buf = [0u8; 777];
    loop {
        let n = r.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        c.extend_from_slice(&buf[..n]);
    }
    assert_eq!(a, c);
}

#[test]
fn el_torito_bios_and_efi() {
    let mut root = Dir::new();
    let boot: Vec<u8> = (0..6000u32).map(|i| (i * 7) as u8).collect();
    root.add_bytes("isolinux/isolinux.bin", boot.clone()).unwrap();
    root.add_bytes("boot/efiboot.img", vec![0xF0; 1_474_560]).unwrap();
    let o = IsoOptions {
        boot: Some(BootOptions {
            bios: Some(BiosBoot { image: "isolinux/isolinux.bin".into(), load_sectors: 4, info_table: true }),
            efi: Some("boot/efiboot.img".into()),
        }),
        ..opts()
    };
    let (v, _) = image(&root, &o);
    let mut c = Cursor::new(&v);
    let vol = open(&mut c, true).unwrap();
    let cat = vol.boot_catalog.expect("boot record");
    let cs = &v[cat as usize * 2048..][..2048];
    let sum = cs[..32].chunks(2).fold(0u16, |s, w| s.wrapping_add(u16::from_le_bytes([w[0], w[1]])));
    assert_eq!(sum, 0);
    assert_eq!((cs[0], cs[30], cs[31]), (1, 0x55, 0xAA));
    let all = walk(&mut c, &vol).unwrap();
    let bin = all.iter().find(|e| e.path == "isolinux/isolinux.bin").unwrap();
    let efi = all.iter().find(|e| e.path == "boot/efiboot.img").unwrap();
    assert_eq!(u32::from_le_bytes(cs[40..44].try_into().unwrap()), bin.extents[0].0);
    assert_eq!(cs[64], 0x91);
    assert_eq!(u32::from_le_bytes(cs[104..108].try_into().unwrap()), efi.extents[0].0);
    assert_eq!(u16::from_le_bytes([cs[102], cs[103]]), 2880);
    let got = read_file(&mut c, bin).unwrap();
    assert_eq!(u32::from_le_bytes(got[12..16].try_into().unwrap()), bin.extents[0].0);
    assert_eq!(u32::from_le_bytes(got[16..20].try_into().unwrap()), 6000);
    assert_eq!(&got[64..], &boot[64..]);
}

#[test]
fn missing_boot_image_is_an_error() {
    let mut root = Dir::new();
    root.add_bytes("a", vec![1]).unwrap();
    let o = IsoOptions { boot: Some(BootOptions { bios: None, efi: Some("nope.img".into()) }), ..opts() };
    assert!(build(&root, &o).is_err());
}

#[test]
fn multi_extent_over_4gib() {
    // Sparse host file: layout only, data is never read.
    let dir = std::env::temp_dir().join(format!("burno-fs-big-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("big.bin");
    let size = MAX_EXTENT * 2 + 12345;
    std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    let mut root = Dir::new();
    root.add_path(&path).unwrap();
    root.add_bytes("small.txt", b"x".to_vec()).unwrap();
    let img = build(&root, &opts()).unwrap();
    // Metadata comes first: read the first 64 sectors.
    let mut head = vec![0u8; 64 * 2048];
    img.reader().read_exact(&mut head).unwrap();
    let mut c = Cursor::new(head);
    for joliet in [true, false] {
        let vol = open(&mut c, joliet).unwrap();
        let all = walk(&mut c, &vol).unwrap();
        let big = all.iter().find(|e| e.path.eq_ignore_ascii_case("big.bin")).unwrap();
        assert_eq!(big.extents.len(), 3);
        assert_eq!(big.size(), size);
        assert_eq!(big.extents[1].0 - big.extents[0].0, (MAX_EXTENT / 2048) as u32);
    }
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

#[test]
fn udf_bridge_all_revisions() {
    use burno_fs::reader::{udf_open, udf_walk};
    use burno_fs::UdfRev;
    let mut root = sample();
    root.add_bytes("Ünïcode ñame €.txt", b"utf".to_vec()).unwrap();
    root.add_bytes(&format!("{}.txt", "L".repeat(200)), b"long".to_vec()).unwrap();
    for rev in [UdfRev::V102, UdfRev::V201, UdfRev::V250, UdfRev::V260] {
        let o = IsoOptions { udf: Some(rev), ..opts() };
        let (v, img) = image(&root, &o);
        let mut c = Cursor::new(&v);
        // ISO side still intact.
        let vol = open(&mut c, true).unwrap();
        assert_eq!(walk(&mut c, &vol).unwrap().iter().filter(|e| !e.is_dir).count(), 308);
        // UDF side.
        let u = udf_open(&mut c, 0).unwrap();
        assert_eq!(u.label, "Test Disc");
        assert_eq!(u.revision, rev.bcd());
        if let Some(md) = &u.metadata {
            // Metadata File extent aligned to 32 sectors, the mirror right after it, same bytes.
            assert!(rev.metadata());
            assert_eq!(md.len(), 1);
            let (at, n) = md[0];
            assert_eq!((at % 32, n % 32), (0, 0));
            let main = &v[at as usize * 2048..(at + n) as usize * 2048];
            let mirror = &v[(at + n) as usize * 2048..(at + 2 * n) as usize * 2048];
            assert_eq!(main, mirror);
        } else {
            assert!(!rev.metadata());
        }
        if std::env::var_os("BURNO_UDFINFO").is_some() {
            let p = std::env::temp_dir().join(format!("burno-udf-{:x}.iso", rev.bcd()));
            std::fs::write(&p, &v).unwrap();
            let o = std::process::Command::new("udfinfo").arg(&p).output().unwrap();
            let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
            assert!(o.status.success() && !text.contains("Error") && !text.contains("Warning"), "{text}");
            assert!(text.contains(&format!("udfrev={:x}.{:02x}", rev.bcd() >> 8, rev.bcd() & 0xFF)), "{text}");
        }
        assert_eq!(u.partition_start + u.partition_len, img.sectors - 1);
        // Final anchor in the last sector.
        let last = &v[v.len() - 2048..];
        assert_eq!(u16::from_le_bytes([last[0], last[1]]), 2);
        let all = udf_walk(&mut c, &u).unwrap();
        let files: Vec<_> = all.iter().filter(|e| !e.is_dir).collect();
        assert_eq!(files.len(), 308);
        for e in files {
            let burno_fs::Node::File(f) = root.get(&e.path).unwrap_or_else(|| panic!("{} not in tree", e.path)) else {
                panic!()
            };
            let burno_fs::Content::Mem(m) = &f.content else { panic!() };
            assert_eq!(&read_file(&mut c, e).unwrap(), m.as_ref(), "{}", e.path);
        }
        assert!(all.iter().any(|e| e.path == "Ünïcode ñame €.txt"));
        assert!(all
            .iter()
            .any(|e| e.path == "level0/level1/level2/level3/level4/level5/level6/level7/level8/level9/deep.txt"));
    }
}

#[test]
fn udf_large_file_extents() {
    use burno_fs::reader::{udf_open, udf_walk};
    let dir = std::env::temp_dir().join(format!("burno-fs-udfbig-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("big.mkv");
    let size = 3 * burno_fs::udf::MAX_AD + 4321;
    std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    let mut root = Dir::new();
    root.add_path(&path).unwrap();
    let img = build(&root, &IsoOptions { udf: Some(burno_fs::UdfRev::V102), ..opts() }).unwrap();
    let mut head = vec![0u8; 300 * 2048];
    img.reader().read_exact(&mut head).unwrap();
    let mut c = Cursor::new(head);
    let u = udf_open(&mut c, 0).unwrap();
    let all = udf_walk(&mut c, &u).unwrap();
    assert_eq!(all[0].extents.len(), 4);
    assert_eq!(all[0].size(), size);
    let vol = open(&mut c, false).unwrap();
    let iso = walk(&mut c, &vol).unwrap();
    assert_eq!(iso[0].extents[0].0, all[0].extents[0].0, "ISO and UDF share the data");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn multisession_import_and_append() {
    use burno_fs::reader::{import, open_at};
    let mut s1 = Dir::new();
    s1.add_bytes("old/keep.txt", b"keep me".to_vec()).unwrap();
    s1.add_bytes("old/replace.txt", b"version 1".to_vec()).unwrap();
    s1.add_bytes("boot.bin", vec![3u8; 3000]).unwrap();
    let (mut disc, img1) = image(&s1, &opts());
    // Gap like a CD session lead-out/lead-in, then session 2.
    let start = img1.sectors + 6900;
    disc.resize(start as usize * 2048, 0);

    let mut c = Cursor::new(&disc);
    let (mut tree, label) = import(&mut c, 0).unwrap();
    assert_eq!(label, "TEST_DISC");
    let mut new = Dir::new();
    new.add_bytes("old/replace.txt", b"version 2".to_vec()).unwrap();
    new.add_bytes("new/added.txt", vec![5u8; 10_000]).unwrap();
    tree.overlay(new);
    let o = IsoOptions { start_lba: start, ..opts() };
    let img2 = build(&tree, &o).unwrap();
    assert_eq!(img2.start_lba, start);
    let mut s2 = Vec::new();
    img2.write_to(&mut s2).unwrap();
    // Only new data is in session 2: metadata + "version 2" + 10 000 bytes.
    assert!(s2.len() <= 40 * 2048, "{}", s2.len() / 2048);
    assert!(!s2.windows(7).any(|w| w == b"keep me"));
    disc.extend_from_slice(&s2);

    for joliet in [true, false] {
        let mut c = Cursor::new(&disc);
        let vol = open_at(&mut c, start, joliet).unwrap();
        assert_eq!(vol.sectors, start + img2.sectors);
        let all = walk(&mut c, &vol).unwrap();
        let get = |p: &str| {
            let e = all.iter().find(|e| e.path.eq_ignore_ascii_case(p)).unwrap_or_else(|| panic!("{p}"));
            read_file(&mut Cursor::new(&disc), e).unwrap()
        };
        assert_eq!(get("old/keep.txt"), b"keep me");
        assert_eq!(get("old/replace.txt"), b"version 2");
        assert_eq!(get("new/added.txt"), vec![5u8; 10_000]);
        assert_eq!(get("boot.bin"), vec![3u8; 3000]);
    }
    // UDF cannot be appended.
    assert!(build(&tree, &IsoOptions { udf: Some(burno_fs::UdfRev::V102), ..o }).is_err());
}
