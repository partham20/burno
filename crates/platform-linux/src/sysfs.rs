//! Pure helpers over sysfs / procfs text, so they can be tested without a drive.

use std::path::Path;

/// `srN` block devices under `/sys/class/block` (any root for tests), sorted by number.
pub fn list_sr(sys_class_block: &Path) -> Vec<String> {
    let mut v: Vec<(u32, String)> = std::fs::read_dir(sys_class_block)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().into_string().ok()?;
            let num = n.strip_prefix("sr")?.parse().ok()?;
            Some((num, n))
        })
        .collect();
    v.sort();
    v.into_iter().map(|(_, n)| n).collect()
}

/// Bytes per command from `queue/max_sectors_kb`: 2 KiB multiple, 2 KiB..1 MiB, 64 KiB if unknown.
pub fn max_transfer_from_kb(text: Option<&str>) -> usize {
    match text.and_then(|t| t.trim().parse::<usize>().ok()) {
        Some(kb) if kb > 0 => (kb * 1024).clamp(2048, 1 << 20) / 2048 * 2048,
        _ => 64 * 1024,
    }
}

/// Where `dev` (e.g. `/dev/sr0`) is mounted, from `/proc/self/mountinfo` text.
pub fn mount_point(mountinfo: &str, dev: &str) -> Option<String> {
    mountinfo.lines().find_map(|l| {
        // id parent maj:min root mountpoint opts ... - fstype source superopts
        let (left, right) = l.split_once(" - ")?;
        let source = right.split_whitespace().nth(1)?;
        (source == dev).then(|| unescape(left.split_whitespace().nth(4).unwrap_or("")))
    })
}

/// mountinfo escapes space, tab, newline and backslash as \ooo.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_sr_devices_in_order() {
        let d = std::env::temp_dir().join(format!("burno-sysfs-{}", std::process::id()));
        for n in ["sr10", "sr2", "sda", "sr0", "srx", "loop0"] {
            std::fs::create_dir_all(d.join(n)).unwrap();
        }
        assert_eq!(list_sr(&d), ["sr0", "sr2", "sr10"]);
        std::fs::remove_dir_all(&d).unwrap();
        assert!(list_sr(Path::new("/nonexistent/burno")).is_empty());
    }

    #[test]
    fn transfer_limits() {
        assert_eq!(max_transfer_from_kb(Some("512\n")), 512 * 1024);
        assert_eq!(max_transfer_from_kb(Some("4096")), 1 << 20);
        assert_eq!(max_transfer_from_kb(Some("1")), 2048);
        assert_eq!(max_transfer_from_kb(Some("127")), 126 * 1024);
        assert_eq!(max_transfer_from_kb(Some("x")), 64 * 1024);
        assert_eq!(max_transfer_from_kb(None), 64 * 1024);
    }

    #[test]
    fn finds_mount_point() {
        let mi = "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n\
                  98 22 11:0 / /media/u/My\\040Disc ro,nosuid - iso9660 /dev/sr0 ro\n";
        assert_eq!(mount_point(mi, "/dev/sr0").as_deref(), Some("/media/u/My Disc"));
        assert_eq!(mount_point(mi, "/dev/sr1"), None);
    }
}
