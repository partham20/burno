//! Hex dump helpers for CDB / sense / data logging.

/// `12 00 00 00 60 00`
pub fn bytes(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 3);
    for (i, x) in b.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{x:02X}"));
    }
    s
}

/// Classic 16-byte-per-line dump with offsets, limited to `max` bytes.
pub fn dump(b: &[u8], max: usize) -> String {
    let n = b.len().min(max);
    let mut out = String::new();
    for (i, line) in b[..n].chunks(16).enumerate() {
        out.push_str(&format!("  {:04X}: {}\n", i * 16, bytes(line)));
    }
    if b.len() > n {
        out.push_str(&format!("  ... {} more bytes\n", b.len() - n));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn formats() {
        assert_eq!(super::bytes(&[0x12, 0, 0x60]), "12 00 60");
        assert_eq!(
            super::dump(&[1; 20], 16),
            "  0000: 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01\n  ... 4 more bytes\n"
        );
    }
}
