//! Scripted mock drive for unit tests and `burno --mock`.
//!
//! Answers per opcode via handlers; unknown opcodes get ILLEGAL REQUEST 20/00.
//! Every CDB is recorded in `history` so tests can assert exact command flows.
//! Mock responses are *synthetic*: they model MMC, not any specific drive.

use crate::cdb::{op, Rt};
use crate::config::{Configuration, FeatureDescriptor};
use crate::sense::{SenseBuf, SenseKey};
use crate::transport::{DataDir, DriveId, Platform, ScsiReply, ScsiTransport, TransportError};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;

pub type Handler = Box<dyn for<'a> FnMut(&[u8], DataDir<'a>) -> ScsiReply + Send>;

/// Copy `payload` into a data-in buffer (truncated to the allocation) and return GOOD.
pub fn respond_in(data: DataDir<'_>, payload: &[u8]) -> ScsiReply {
    match data {
        DataDir::In(b) => {
            let n = b.len().min(payload.len());
            b[..n].copy_from_slice(&payload[..n]);
            ScsiReply::good(n)
        }
        _ => ScsiReply::check(SenseBuf::fixed(SenseKey::IllegalRequest, 0x24, 0x00)),
    }
}

enum Injection {
    /// Fail the next command with this sense.
    Fail(SenseBuf),
    /// Run the next command normally but report CHECK CONDITION with this sense (e.g. RECOVERED).
    WithData(SenseBuf),
}

pub struct MockDrive {
    handlers: HashMap<u8, Handler>,
    injections: VecDeque<Injection>,
    /// Every CDB executed, in order.
    pub history: Vec<Vec<u8>>,
    /// Required buffer alignment; misaligned data buffers fail like a strict adapter would.
    pub align: usize,
    pub max_xfer: usize,
}

impl Default for MockDrive {
    fn default() -> Self {
        Self::new()
    }
}

impl MockDrive {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            injections: VecDeque::new(),
            history: Vec::new(),
            align: 1,
            max_xfer: 64 * 1024,
        }
    }

    pub fn on<F>(&mut self, opcode: u8, f: F) -> &mut Self
    where
        F: for<'a> FnMut(&[u8], DataDir<'a>) -> ScsiReply + Send + 'static,
    {
        self.handlers.insert(opcode, Box::new(f));
        self
    }

    pub fn inject_once(&mut self, sense: SenseBuf) {
        self.injections.push_back(Injection::Fail(sense));
    }

    pub fn inject_once_with_data(&mut self, sense: SenseBuf) {
        self.injections.push_back(Injection::WithData(sense));
    }

    /// A drive that answers TEST UNIT READY, INQUIRY and GET CONFIGURATION per `spec`.
    pub fn from_spec(spec: MockSpec) -> Self {
        let mut m = Self::new();
        let medium = spec.medium;
        m.on(op::TEST_UNIT_READY, move |_, _| match medium {
            Some(_) => ScsiReply::good(0),
            None => ScsiReply::check(SenseBuf::fixed(SenseKey::NotReady, 0x3A, 0x01)),
        });
        let s1 = spec.clone();
        m.on(op::INQUIRY, move |cdb, data| s1.reply_inquiry(cdb, data));
        let s2 = spec;
        m.on(op::GET_CONFIGURATION, move |cdb, data| s2.reply_config(cdb, data));
        m
    }
}

impl ScsiTransport for MockDrive {
    fn execute(&mut self, cdb: &[u8], data: DataDir<'_>, _timeout: Duration) -> Result<ScsiReply, TransportError> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(TransportError::InvalidCdb("length must be 1..=16"));
        }
        let ptr = match &data {
            DataDir::In(b) => b.as_ptr() as usize,
            DataDir::Out(b) => b.as_ptr() as usize,
            DataDir::None => 0,
        };
        if self.align > 1 && ptr % self.align != 0 {
            return Err(TransportError::Io(std::io::Error::other("mock: misaligned data buffer")));
        }
        if data.len() > self.max_xfer {
            return Err(TransportError::Io(std::io::Error::other("mock: transfer exceeds max_transfer")));
        }
        self.history.push(cdb.to_vec());
        let late = match self.injections.pop_front() {
            Some(Injection::Fail(s)) => return Ok(ScsiReply::check(s)),
            Some(Injection::WithData(s)) => Some(s),
            None => None,
        };
        let mut r = match self.handlers.get_mut(&cdb[0]) {
            Some(h) => h(cdb, data),
            None => ScsiReply::check(SenseBuf::fixed(SenseKey::IllegalRequest, 0x20, 0x00)),
        };
        if let Some(s) = late {
            r.status = crate::transport::status::CHECK_CONDITION;
            r.sense = s;
        }
        Ok(r)
    }
    fn max_transfer(&self) -> usize {
        self.max_xfer
    }
    fn alignment(&self) -> usize {
        self.align
    }
}

/// Description of a synthetic drive.
#[derive(Debug, Clone)]
pub struct MockSpec {
    pub vendor: String,
    pub product: String,
    pub revision: String,
    /// Profiles the drive supports, in reporting order.
    pub profiles: Vec<u16>,
    /// Current profile, `None` = no medium.
    pub medium: Option<u16>,
    /// Extra features: (code, version, data). Marked current when a medium is loaded.
    pub extra: Vec<(u16, u8, Vec<u8>)>,
    /// Physical interface value for the Core feature.
    pub interface: u32,
}

impl MockSpec {
    pub fn dvd_writer(medium: Option<u16>) -> Self {
        Self {
            vendor: "BURNO".into(),
            product: "MOCK DVD-RW".into(),
            revision: "0.01".into(),
            profiles: vec![
                0x0012, 0x0011, 0x0015, 0x0014, 0x0013, 0x001A, 0x001B, 0x002B, 0x0010, 0x0009, 0x000A, 0x0008,
            ],
            medium,
            extra: vec![
                (0x001E, 2, vec![0, 0, 0, 0]),
                (0x001F, 1, vec![0, 0, 0, 0]),
                (0x002D, 2, vec![0x46, 0, 0, 0]),
                (0x002E, 1, vec![0x6E, 0, 0x3F, 0xFF]),
                (0x002F, 1, vec![0x4C, 0, 0, 0]),
            ],
            interface: 7,
        }
    }

    pub fn bd_writer(medium: Option<u16>) -> Self {
        let mut s = Self::dvd_writer(medium);
        s.product = "MOCK BD-RE".into();
        let mut p = vec![0x0043, 0x0042, 0x0041, 0x0040];
        p.extend(s.profiles);
        s.profiles = p;
        s.extra.push((0x0040, 1, vec![0; 28]));
        s.extra.push((0x0041, 1, vec![0; 20]));
        s.extra.push((0x0108, 0, b"MOCKSN0001  ".to_vec()));
        s
    }

    pub fn reply_inquiry(&self, cdb: &[u8], data: DataDir<'_>) -> ScsiReply {
        let inq = self.inquiry_bytes();
        let alloc = u16::from_be_bytes([cdb[3], cdb[4]]) as usize;
        respond_in(data, &inq[..alloc.min(inq.len())])
    }

    /// GET CONFIGURATION with RT filtering, current profile from `self.medium`.
    pub fn reply_config(&self, cdb: &[u8], data: DataDir<'_>) -> ScsiReply {
        let rt = match cdb[1] & 3 {
            0 => Rt::All,
            1 => Rt::Current,
            2 => Rt::One,
            _ => return ScsiReply::check(SenseBuf::fixed(SenseKey::IllegalRequest, 0x24, 0x00)),
        };
        let start = u16::from_be_bytes([cdb[2], cdb[3]]);
        let alloc = u16::from_be_bytes([cdb[7], cdb[8]]) as usize;
        let feats: Vec<FeatureDescriptor> = self
            .features()
            .into_iter()
            .filter(|f| match rt {
                Rt::All => f.code >= start,
                Rt::Current => f.code >= start && f.current,
                Rt::One => f.code == start,
            })
            .collect();
        let resp = Configuration::encode(self.medium.unwrap_or(0), &feats);
        respond_in(data, &resp[..alloc.min(resp.len())])
    }

    pub fn inquiry_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; 96];
        b[0] = crate::inquiry::DEVICE_TYPE_MMC;
        b[1] = 0x80;
        b[2] = 0x06;
        b[3] = 0x02;
        b[4] = 91;
        pad(&mut b[8..16], &self.vendor);
        pad(&mut b[16..32], &self.product);
        pad(&mut b[32..36], &self.revision);
        b
    }

    pub fn features(&self) -> Vec<FeatureDescriptor> {
        let mut plist = Vec::new();
        for &p in &self.profiles {
            plist.extend_from_slice(&p.to_be_bytes());
            plist.push((Some(p) == self.medium) as u8);
            plist.push(0);
        }
        let loaded = self.medium.is_some();
        let mut v = vec![
            FeatureDescriptor { code: 0x0000, version: 0, persistent: true, current: true, data: plist },
            FeatureDescriptor {
                code: 0x0001,
                version: 2,
                persistent: true,
                current: true,
                data: [self.interface.to_be_bytes().as_slice(), &[1, 0, 0, 0]].concat(),
            },
            FeatureDescriptor { code: 0x0003, version: 1, persistent: true, current: true, data: vec![0x29, 0, 0, 0] },
        ];
        for (code, version, data) in &self.extra {
            let always = *code >= 0x0100;
            v.push(FeatureDescriptor {
                code: *code,
                version: *version,
                persistent: always,
                current: always || loaded,
                data: data.clone(),
            });
        }
        v.sort_by_key(|f| f.code);
        v
    }
}

fn pad(dst: &mut [u8], s: &str) {
    dst.fill(b' ');
    let n = dst.len().min(s.len());
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

/// Platform with two synthetic drives, for `burno --mock` and CLI tests.
pub struct MockPlatform {
    pub drives: Vec<(DriveId, MockSpec)>,
}

impl Default for MockPlatform {
    fn default() -> Self {
        Self {
            drives: vec![
                (DriveId { name: "MOCK0".into(), path: "mock:0".into() }, MockSpec::bd_writer(Some(0x0041))),
                (DriveId { name: "MOCK1".into(), path: "mock:1".into() }, MockSpec::dvd_writer(None)),
            ],
        }
    }
}

impl Platform for MockPlatform {
    type Transport = MockDrive;
    fn enumerate(&self) -> Result<Vec<DriveId>, TransportError> {
        Ok(self.drives.iter().map(|(id, _)| id.clone()).collect())
    }
    fn open(&self, id: &DriveId) -> Result<MockDrive, TransportError> {
        self.drives
            .iter()
            .find(|(d, _)| d == id)
            .map(|(_, s)| MockDrive::from_spec(s.clone()))
            .ok_or_else(|| TransportError::NotFound(id.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_enumerates_and_opens() {
        let p = MockPlatform::default();
        let ids = p.enumerate().unwrap();
        assert_eq!(ids.len(), 2);
        assert!(p.open(&ids[1]).is_ok());
        let bogus = DriveId { name: "X".into(), path: "x".into() };
        assert!(matches!(p.open(&bogus), Err(TransportError::NotFound(_))));
    }

    #[test]
    fn rejects_bad_cdb() {
        let mut m = MockDrive::new();
        assert!(m.execute(&[], DataDir::None, Duration::from_secs(1)).is_err());
        assert!(m.execute(&[0; 17], DataDir::None, Duration::from_secs(1)).is_err());
    }

    #[test]
    fn inquiry_honours_alloc() {
        let mut m = MockDrive::from_spec(MockSpec::dvd_writer(None));
        let mut b = [0u8; 96];
        let r = m.execute(&crate::cdb::inquiry(36), DataDir::In(&mut b), Duration::from_secs(1)).unwrap();
        assert_eq!(r.transferred, 36);
    }
}
