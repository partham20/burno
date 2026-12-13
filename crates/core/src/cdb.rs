//! CDB builders. Pure functions: bytes in, bytes out, unit-tested against the spec layout.

pub mod op {
    pub const TEST_UNIT_READY: u8 = 0x00;
    pub const REQUEST_SENSE: u8 = 0x03;
    pub const INQUIRY: u8 = 0x12;
    pub const GET_CONFIGURATION: u8 = 0x46;
}

/// TEST UNIT READY (SPC): 6 bytes, no data.
pub fn test_unit_ready() -> [u8; 6] {
    [op::TEST_UNIT_READY, 0, 0, 0, 0, 0]
}

/// REQUEST SENSE (SPC), fixed format.
pub fn request_sense(alloc: u8) -> [u8; 6] {
    [op::REQUEST_SENSE, 0, 0, 0, alloc, 0]
}

/// Standard INQUIRY (EVPD=0). Allocation length in bytes 3..4 (SPC-3+);
/// we keep it < 256 so SPC-2 devices that only read byte 4 behave the same.
pub fn inquiry(alloc: u8) -> [u8; 6] {
    [op::INQUIRY, 0, 0, 0, alloc, 0]
}

/// GET CONFIGURATION RT field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rt {
    /// All features starting at `start`, current or not.
    All = 0,
    /// Only features with the Current bit set, starting at `start`.
    Current = 1,
    /// Exactly the feature `start`.
    One = 2,
}

/// GET CONFIGURATION (MMC 46h): 10 bytes.
pub fn get_configuration(rt: Rt, start: u16, alloc: u16) -> [u8; 10] {
    let s = start.to_be_bytes();
    let a = alloc.to_be_bytes();
    [op::GET_CONFIGURATION, rt as u8, s[0], s[1], 0, 0, 0, a[0], a[1], 0]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layouts() {
        assert_eq!(test_unit_ready(), [0; 6]);
        assert_eq!(request_sense(18), [0x03, 0, 0, 0, 18, 0]);
        assert_eq!(inquiry(96), [0x12, 0, 0, 0, 96, 0]);
        assert_eq!(get_configuration(Rt::One, 0x002D, 0x1234), [0x46, 2, 0x00, 0x2D, 0, 0, 0, 0x12, 0x34, 0]);
    }
}
