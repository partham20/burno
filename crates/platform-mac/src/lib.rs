//! BurnO macOS platform: MMC authoring devices through IOKit's SCSITaskDeviceInterface.
//!
//! The IOKit calls are in `src/iokit.c` (compiled against Apple's headers by `build.rs`); this
//! file is the only Rust `unsafe` for macOS and wraps that small C ABI. On other targets the
//! crate is empty.
#![cfg(target_os = "macos")]

use burno_core::sense::{SenseBuf, SENSE_LEN};
use burno_core::{DataDir, DriveId, Platform, ScsiReply, ScsiTransport, TransportError};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::io;
use std::time::Duration;

const ERR_NOT_FOUND: c_int = -1;
const ERR_PLUGIN: c_int = -2;
const ERR_BUSY: c_int = -3;
const ERR_TASK: c_int = -4;

extern "C" {
    fn burno_mac_list(ids: *mut u64, cap: c_int) -> c_int;
    fn burno_mac_ident(id: u64, vendor: *mut c_char, vcap: usize, product: *mut c_char, pcap: usize);
    fn burno_mac_open(id: u64, out: *mut *mut c_void, bsd: *mut c_char, bsd_cap: usize) -> c_int;
    fn burno_mac_close(h: *mut c_void);
    #[allow(clippy::too_many_arguments)]
    fn burno_mac_exec(
        h: *mut c_void,
        cdb: *const u8,
        cdb_len: u8,
        buf: *mut u8,
        len: u64,
        dir: c_int,
        timeout_ms: u32,
        sense: *mut u8,
        sense_cap: u32,
        status: *mut u8,
        done: *mut u64,
    ) -> c_int;
}

/// DriveId.path is `iokit:<registry entry id>`.
fn parse_path(p: &str) -> Option<u64> {
    p.strip_prefix("iokit:")?.parse().ok()
}

/// Message for a device macOS will not hand over.
fn busy(what: &str, bsd: &str) -> String {
    if bsd.is_empty() {
        format!("{what} is in use by another app; quit other burning or disc apps and try again")
    } else {
        format!("{what}: macOS has the disc mounted ({bsd}); unmount it first: diskutil unmountDisk /dev/{bsd}")
    }
}

fn err(code: c_int, what: &str) -> TransportError {
    match code {
        ERR_NOT_FOUND => TransportError::NotFound(what.into()),
        ERR_BUSY => TransportError::Io(io::Error::other(busy(what, ""))),
        ERR_PLUGIN => TransportError::Io(io::Error::other(format!("{what}: IOKit MMC interface not available"))),
        ERR_TASK => TransportError::Io(io::Error::other(format!("{what}: SCSI task did not complete"))),
        c => TransportError::Io(io::Error::other(format!("{what}: IOKit error {:#010x}", c as u32))),
    }
}

/// One authoring device with exclusive access held (macOS requires it to send any command).
pub struct MacTransport {
    h: *mut c_void,
    what: String,
}

// SAFETY: the handle is only used through &mut self, so by one thread at a time.
unsafe impl Send for MacTransport {}

impl MacTransport {
    pub fn open(id: &DriveId) -> Result<Self, TransportError> {
        let reg = parse_path(&id.path).ok_or_else(|| TransportError::NotFound(id.path.clone()))?;
        let mut h = std::ptr::null_mut();
        let mut bsd = [0 as c_char; 64];
        // SAFETY: out-pointer to a local and a 64-byte buffer the C side NUL-terminates.
        let r = unsafe { burno_mac_open(reg, &mut h, bsd.as_mut_ptr(), bsd.len()) };
        if r == ERR_BUSY {
            // SAFETY: zero-initialised buffer, NUL-terminated.
            let b = unsafe { CStr::from_ptr(bsd.as_ptr()) }.to_string_lossy().into_owned();
            return Err(TransportError::Io(io::Error::other(busy(&id.name, &b))));
        }
        if r != 0 || h.is_null() {
            return Err(err(r, &id.name));
        }
        Ok(Self { h, what: id.name.clone() })
    }
}

impl Drop for MacTransport {
    fn drop(&mut self) {
        // SAFETY: h came from burno_mac_open and is closed once.
        unsafe { burno_mac_close(self.h) }
    }
}

impl ScsiTransport for MacTransport {
    fn execute(&mut self, cdb: &[u8], mut data: DataDir<'_>, timeout: Duration) -> Result<ScsiReply, TransportError> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(TransportError::InvalidCdb("length must be 1..=16"));
        }
        let len = data.len();
        let (dir, ptr) = match &mut data {
            DataDir::None => (0, std::ptr::null_mut()),
            DataDir::Out(b) => (1, b.as_ptr() as *mut u8),
            DataDir::In(b) => (2, b.as_mut_ptr()),
        };
        let mut sense = [0u8; SENSE_LEN];
        let (mut status, mut done) = (0u8, 0u64);
        let ms = timeout.as_millis().clamp(1000, u32::MAX as u128) as u32;
        // SAFETY: cdb, data and sense buffers are live and sized as passed for this synchronous call;
        // for Out the device only reads the buffer.
        let r = unsafe {
            burno_mac_exec(
                self.h,
                cdb.as_ptr(),
                cdb.len() as u8,
                ptr,
                len as u64,
                dir,
                ms,
                sense.as_mut_ptr(),
                SENSE_LEN as u32,
                &mut status,
                &mut done,
            )
        };
        if r != 0 {
            return Err(err(r, &self.what));
        }
        let sense = if status != 0 { SenseBuf::from_slice(&sense) } else { SenseBuf::default() };
        Ok(ScsiReply { status, sense, transferred: (done as usize).min(len) })
    }

    /// Exclusive access is taken at open on macOS (the OS requires it for any command).
    fn exclusive(&mut self, _on: bool) -> Result<bool, TransportError> {
        Ok(true)
    }
}

/// All IOKit SCSITask authoring devices (CD/DVD/BD writers and readers), named `cd0`, `cd1`, …
pub struct MacPlatform;

impl Platform for MacPlatform {
    type Transport = MacTransport;

    fn enumerate(&self) -> Result<Vec<DriveId>, TransportError> {
        let mut ids = [0u64; 32];
        // SAFETY: buffer of 32 entries, cap passed.
        let n = unsafe { burno_mac_list(ids.as_mut_ptr(), ids.len() as c_int) }.clamp(0, 32) as usize;
        Ok(ids[..n]
            .iter()
            .enumerate()
            .map(|(i, id)| DriveId { name: format!("cd{i}"), path: format!("iokit:{id}") })
            .collect())
    }

    fn open(&self, id: &DriveId) -> Result<MacTransport, TransportError> {
        MacTransport::open(id)
    }
}

/// Vendor and product as IOKit reports them (without opening the device).
pub fn ident(id: &DriveId) -> Option<(String, String)> {
    let reg = parse_path(&id.path)?;
    let (mut v, mut p) = ([0 as c_char; 64], [0 as c_char; 64]);
    // SAFETY: two 64-byte buffers, NUL-terminated by the C side (or left empty).
    unsafe { burno_mac_ident(reg, v.as_mut_ptr(), v.len(), p.as_mut_ptr(), p.len()) };
    // SAFETY: zero-initialised buffers, so always NUL-terminated.
    let s = |b: &[c_char]| unsafe { CStr::from_ptr(b.as_ptr()) }.to_string_lossy().trim().to_string();
    Some((s(&v), s(&p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_listing() {
        assert_eq!(parse_path("iokit:4294968123"), Some(4294968123));
        assert_eq!(parse_path("/dev/disk4"), None);
        // CI runners have no optical drive: enumeration must work and return nothing, not fail.
        let v = MacPlatform.enumerate().unwrap();
        for d in &v {
            assert!(d.path.starts_with("iokit:"));
        }
        assert!(busy("cd0", "disk4").contains("diskutil unmountDisk /dev/disk4"));
        assert!(busy("cd0", "").contains("in use"));
        let missing = DriveId { name: "cd9".into(), path: "iokit:1".into() };
        assert!(MacTransport::open(&missing).is_err());
    }
}
