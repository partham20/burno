//! Typed MMC commands over any [`ScsiTransport`].

use crate::buf::AlignedBuf;
use crate::cdb::{self, Rt};
use crate::config::Configuration;
use crate::error::MmcError;
use crate::inquiry::Inquiry;
use crate::sense::{Sense, SenseClass};
use crate::transport::{status, DataDir, ScsiReply, ScsiTransport};
use std::time::Duration;

/// Timeout for commands that return immediately.
pub const SHORT_TIMEOUT: Duration = Duration::from_secs(30);

/// Largest GET CONFIGURATION allocation we ask for (even, < 64 KiB).
pub const MAX_CONFIG_ALLOC: usize = 0xFFF8;

/// Map a transport reply to success (bytes transferred) or an [`MmcError`].
pub fn interpret(r: &ScsiReply) -> Result<usize, MmcError> {
    match r.status {
        status::GOOD => Ok(r.transferred),
        status::CHECK_CONDITION => match r.sense.parse() {
            Some(s) if s.class() == SenseClass::Ok => Ok(r.transferred),
            Some(s) => Err(MmcError::Check(s)),
            None => Err(MmcError::CheckNoSense),
        },
        s => Err(MmcError::Status(s)),
    }
}

pub struct Drive<T: ScsiTransport> {
    t: T,
    /// UNIT ATTENTION (media changed, reset) is reported once and then cleared;
    /// commands are reissued up to this many times.
    pub ua_retries: u8,
}

impl<T: ScsiTransport> Drive<T> {
    pub fn new(t: T) -> Self {
        Self { t, ua_retries: 2 }
    }
    pub fn transport(&self) -> &T {
        &self.t
    }
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.t
    }
    pub fn into_inner(self) -> T {
        self.t
    }

    /// Execute a raw CDB and interpret status/sense.
    pub fn exec(&mut self, cdb: &[u8], data: DataDir<'_>, timeout: Duration) -> Result<usize, MmcError> {
        let mut data = data;
        let mut left = self.ua_retries;
        loop {
            let d = match &mut data {
                DataDir::None => DataDir::None,
                DataDir::In(b) => DataDir::In(b),
                DataDir::Out(b) => DataDir::Out(b),
            };
            let r = self.t.execute(cdb, d, timeout)?;
            match interpret(&r) {
                Err(e) if left > 0 && e.class() == Some(SenseClass::UnitAttention) => {
                    log::debug!(target: "burno::scsi", "unit attention ({e}), reissuing {:02X}", cdb[0]);
                    left -= 1;
                }
                x => return x,
            }
        }
    }

    /// Data-in command into an aligned buffer; returns the bytes the drive sent.
    pub fn read_in(&mut self, cdb: &[u8], len: usize, timeout: Duration) -> Result<Vec<u8>, MmcError> {
        let mut buf = AlignedBuf::new(len, self.t.alignment());
        let n = self.exec(cdb, DataDir::In(buf.as_mut_slice()), timeout)?;
        Ok(buf.as_slice()[..n.min(len)].to_vec())
    }

    pub fn test_unit_ready(&mut self) -> Result<(), MmcError> {
        self.exec(&cdb::test_unit_ready(), DataDir::None, SHORT_TIMEOUT).map(|_| ())
    }

    /// REQUEST SENSE: `None` if the drive reports nothing pending.
    pub fn request_sense(&mut self) -> Result<Option<Sense>, MmcError> {
        let b = self.read_in(&cdb::request_sense(18), 18, SHORT_TIMEOUT)?;
        Ok(Sense::parse(&b).filter(|s| s.class() != SenseClass::Ok || s.progress.is_some()))
    }

    pub fn inquiry(&mut self) -> Result<Inquiry, MmcError> {
        let b = self.read_in(&cdb::inquiry(96), 96, SHORT_TIMEOUT)?;
        Inquiry::parse(&b)
    }

    /// GET CONFIGURATION in two steps: header (8 bytes) to learn the length,
    /// then the full response. Some drives/bridges misbehave with a huge
    /// first allocation, so we never guess.
    pub fn get_configuration(&mut self, rt: Rt, start: u16) -> Result<Configuration, MmcError> {
        let head = self.read_in(&cdb::get_configuration(rt, start, 8), 8, SHORT_TIMEOUT)?;
        let c = Configuration::parse(&head)?;
        if c.total_len <= Configuration::HEADER_LEN {
            return Ok(c);
        }
        let want = c.total_len.min(MAX_CONFIG_ALLOC).min(self.t.max_transfer());
        let want = (want + 1) & !1; // even transfer length, SPTI-friendly
        let full = self.read_in(&cdb::get_configuration(rt, start, want as u16), want, SHORT_TIMEOUT)?;
        Configuration::parse(&full)
    }

    /// Current profile only (header of GET CONFIGURATION RT=1). 0 = no medium.
    pub fn current_profile(&mut self) -> Result<u16, MmcError> {
        let head = self.read_in(&cdb::get_configuration(Rt::Current, 0, 8), 8, SHORT_TIMEOUT)?;
        Ok(Configuration::parse(&head)?.current_profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockDrive, MockSpec};
    use crate::sense::{SenseBuf, SenseKey};

    #[test]
    fn inquiry_and_config() {
        let mut d = Drive::new(MockDrive::from_spec(MockSpec::bd_writer(Some(0x0041))));
        let i = d.inquiry().unwrap();
        assert_eq!(i.product, "MOCK BD-RE");
        let c = d.get_configuration(Rt::All, 0).unwrap();
        assert!(!c.truncated);
        assert_eq!(c.current_profile, 0x0041);
        assert!(c.profiles().iter().any(|p| p.profile == 0x0043));
        assert!(c.feature(0x0041).unwrap().current);
        // exact CDB sequence: INQUIRY, GET CONFIGURATION alloc 8, then full length
        let h = &d.transport().history;
        assert_eq!(h[0], cdb::inquiry(96).to_vec());
        assert_eq!(h[1], cdb::get_configuration(Rt::All, 0, 8).to_vec());
        assert_eq!(h[2][..7], cdb::get_configuration(Rt::All, 0, 0)[..7]);
        let alloc = u16::from_be_bytes([h[2][7], h[2][8]]) as usize;
        assert_eq!(alloc, (c.total_len + 1) & !1);
        assert_eq!(d.current_profile().unwrap(), 0x0041);
    }

    #[test]
    fn config_rt_filters() {
        let mut d = Drive::new(MockDrive::from_spec(MockSpec::bd_writer(None)));
        let all = d.get_configuration(Rt::All, 0).unwrap();
        assert_eq!(all.current_profile, 0);
        let cur = d.get_configuration(Rt::Current, 0).unwrap();
        assert!(cur.features.len() < all.features.len());
        assert!(cur.features.iter().all(|f| f.current));
        let one = d.get_configuration(Rt::One, 0x0041).unwrap();
        assert_eq!(one.features.len(), 1);
        assert_eq!(one.features[0].code, 0x0041);
        let from = d.get_configuration(Rt::All, 0x0040).unwrap();
        assert!(from.features.iter().all(|f| f.code >= 0x0040));
    }

    #[test]
    fn tur_no_medium_and_ready() {
        let mut d = Drive::new(MockDrive::from_spec(MockSpec::dvd_writer(None)));
        let e = d.test_unit_ready().unwrap_err();
        assert_eq!(e.class(), Some(SenseClass::NoMedium));
        let mut d = Drive::new(MockDrive::from_spec(MockSpec::dvd_writer(Some(0x0011))));
        d.test_unit_ready().unwrap();
    }

    #[test]
    fn unsupported_opcode_is_illegal_request() {
        let mut d = Drive::new(MockDrive::new());
        let e = d.exec(&[0xFF, 0, 0, 0, 0, 0], DataDir::None, SHORT_TIMEOUT).unwrap_err();
        let s = e.sense().unwrap();
        assert_eq!((s.key, s.asc, s.ascq), (SenseKey::IllegalRequest, 0x20, 0x00));
    }

    #[test]
    fn unit_attention_then_ok() {
        let mut m = MockDrive::from_spec(MockSpec::dvd_writer(Some(0x001B)));
        m.inject_once(SenseBuf::fixed(SenseKey::UnitAttention, 0x28, 0x00));
        let mut d = Drive::new(m);
        assert!(d.inquiry().is_ok());
        assert_eq!(d.transport().history.len(), 2);
        d.ua_retries = 0;
        d.transport_mut().inject_once(SenseBuf::fixed(SenseKey::UnitAttention, 0x28, 0x00));
        assert_eq!(d.inquiry().unwrap_err().class(), Some(SenseClass::UnitAttention));
    }

    #[test]
    fn recovered_error_is_success() {
        let mut m = MockDrive::from_spec(MockSpec::dvd_writer(Some(0x001B)));
        m.inject_once_with_data(SenseBuf::fixed(SenseKey::RecoveredError, 0x00, 0x00));
        let mut d = Drive::new(m);
        assert!(d.inquiry().is_ok());
    }

    #[test]
    fn non_check_status() {
        let r = ScsiReply { status: status::BUSY, sense: SenseBuf::default(), transferred: 0 };
        assert!(matches!(interpret(&r), Err(MmcError::Status(0x08))));
        let r = ScsiReply { status: status::CHECK_CONDITION, sense: SenseBuf::default(), transferred: 0 };
        assert!(matches!(interpret(&r), Err(MmcError::CheckNoSense)));
    }

    #[test]
    fn alignment_honoured() {
        let mut m = MockDrive::from_spec(MockSpec::bd_writer(None));
        m.align = 4096;
        let mut d = Drive::new(m);
        d.inquiry().unwrap();
        d.get_configuration(Rt::All, 0).unwrap();
    }

    #[test]
    fn request_sense_progress() {
        let mut m = MockDrive::new();
        m.on(cdb::op::REQUEST_SENSE, |_, data| {
            let mut b = [0u8; 18];
            b[0] = 0x70;
            b[2] = 0x02;
            b[7] = 10;
            b[12] = 0x04;
            b[13] = 0x04;
            b[15] = 0x80;
            b[16] = 0x40;
            crate::mock::respond_in(data, &b)
        });
        let mut d = Drive::new(m);
        let s = d.request_sense().unwrap().unwrap();
        assert_eq!(s.progress, Some(0x4000));
    }
}
