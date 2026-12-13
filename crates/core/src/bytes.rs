//! Big-endian field helpers for response parsing. Out-of-range reads return 0.

pub fn u8_at(b: &[u8], o: usize) -> u8 {
    b.get(o).copied().unwrap_or(0)
}
pub fn be16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([u8_at(b, o), u8_at(b, o + 1)])
}
pub fn be24(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([0, u8_at(b, o), u8_at(b, o + 1), u8_at(b, o + 2)])
}
pub fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([u8_at(b, o), u8_at(b, o + 1), u8_at(b, o + 2), u8_at(b, o + 3)])
}
pub fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_be_bytes());
}
pub fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_be_bytes());
}
