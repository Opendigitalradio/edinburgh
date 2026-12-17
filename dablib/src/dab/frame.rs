use derive_more::Debug;
use log;
use serde::Serialize;
use thiserror::Error;

use super::fic::{Fic, FicDecoder, Fig};
use super::fic_stats::CarriedFig;

#[derive(Debug, Error)]
pub enum FrameDecodeError {
    #[error("Frame too short: {l}")]
    FrameTooShort { l: usize },

    #[error("Unknown frame: {kind}")]
    UnknownKind { kind: String },
}

#[derive(Debug, Serialize)]
pub struct FrameDecodeResult {
    pub tags: Vec<Tag>,
}

impl FrameDecodeResult {
    pub fn new(tags: Vec<Tag>) -> Self {
        Self { tags }
    }
}

#[derive(Debug, Serialize)]
pub struct Frame {
    data: Vec<u8>,
}

impl Frame {
    pub fn from_bytes(data: &[u8]) -> Result<FrameDecodeResult, FrameDecodeError> {
        if data.len() < 12 {
            return Err(FrameDecodeError::FrameTooShort { l: data.len() });
        }

        let kind = std::str::from_utf8(&data[..2]).unwrap();

        if kind != "AF" {
            return Err(FrameDecodeError::UnknownKind {
                kind: kind.to_string(),
            });
        }

        // LEN: combine bytes 2-5 into a length value.
        let len = u32::from_be_bytes([data[2], data[3], data[4], data[5]]) as usize;

        let mut tags: Vec<Tag> = Vec::new();

        let mut i = 0usize;

        // println!("Frame: kind: {}, len: {}", kind, len);

        while i < len.saturating_sub(8) {
            let start = 10 + i;

            // avoid overflow
            if start + 8 > data.len() {
                break;
            }

            let tag_item = &data[start..];

            let tag_len =
                u32::from_be_bytes([tag_item[4], tag_item[5], tag_item[6], tag_item[7]]) as usize;

            match Self::parse_tag(tag_item) {
                Ok(tag) => {
                    tags.push(tag);
                }
                Err(_e) => {
                    // log::debug!("Error parsing tag: {:?}", _e);
                }
            }

            // i += 4 + 4 + (tag_len + 7) / 8;
            i += 4 + 4 + tag_len.div_ceil(8);
        }

        let result = FrameDecodeResult::new(tags);

        Ok(result)
    }

    fn parse_tag(data: &[u8]) -> Result<Tag, TagError> {
        let name = std::str::from_utf8(data.get(..4).unwrap_or(&[])).unwrap_or("");
        let kind = if name.starts_with("est") { "est" } else { name };
        // let value = data[8..].to_vec();

        match kind {
            // tags we actually care
            "deti" => match DetiTag::from_bytes(data) {
                Ok(tag) => Ok(Tag::Deti(tag)),
                Err(e) => Err(e),
            },
            "est" => match EstTag::from_bytes(data) {
                Ok(tag) => Ok(Tag::Est(tag)),
                Err(e) => Err(e),
            },
            // tags i guess we don't care
            "*ptr" => Ok(Tag::Ptr(PtrTag())),
            "*dmy" => Ok(Tag::Dmy(DmyTag())),
            // tags i don't know what they are...
            "Fsst" => Ok(Tag::Fsst(FsstTag {})),
            "Fptt" => Ok(Tag::Fptt(FpttTag {})),
            "Fsid" => Ok(Tag::Fsid(FsidTag {})),
            _ => Err(TagError::Unsupported {
                name: kind.to_string(),
            }),
        }
    }
}

#[derive(Debug, Error)]
pub enum TagError {
    #[error("Unsupported tag: {name}")]
    Unsupported { name: String },

    #[error("Invalid size: {l}")]
    InvalidSize { l: usize },
}

#[derive(Debug, Serialize)]
pub enum Tag {
    Deti(DetiTag),
    Est(EstTag),
    Ptr(PtrTag),
    Dmy(DmyTag),
    Fsst(FsstTag),
    Fptt(FpttTag),
    Fsid(FsidTag),
}

// tags i don't think we have to care about
#[derive(Debug, Serialize)]
pub struct PtrTag();

#[derive(Debug, Serialize)]
pub struct DmyTag();

/// Absolute timestamp (ATST) of a frame: when it is to be transmitted
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EdiTimestamp {
    /// offset between UTC and `seconds`, in seconds
    pub utco: u8,
    /// SI seconds since 2000-01-01 T 00:00:00 UTC
    pub seconds: u32,
    /// offset to the full second in units of 1 / 16 384 000 s, 0xFFFFFF if there is none
    pub tsta: u32,
}

impl EdiTimestamp {
    const UNIX_2000: i64 = 946_684_800;
    const TSTA_NULL: u32 = 0xFF_FFFF;
    const TSTA_PER_MS: u32 = 16_384;

    fn from_bytes(data: &[u8; 8]) -> Self {
        Self {
            utco: data[0],
            seconds: u32::from_be_bytes([data[1], data[2], data[3], data[4]]),
            tsta: u32::from_be_bytes([0, data[5], data[6], data[7]]),
        }
    }

    /// offset to the full second in microseconds, the only information in a relative timestamp
    pub fn offset_us(&self) -> Option<i64> {
        (self.tsta != Self::TSTA_NULL).then(|| self.tsta as i64 * 1000 / Self::TSTA_PER_MS as i64)
    }

    /// Unix time in microseconds, None for a relative timestamp (UTCO and seconds are 0)
    pub fn unix_us(&self) -> Option<i64> {
        if self.utco == 0 && self.seconds == 0 {
            return None;
        }
        let seconds = Self::UNIX_2000 + self.seconds as i64 - self.utco as i64;
        Some(seconds * 1_000_000 + self.offset_us()?)
    }
}

// tags we care about
#[derive(Debug, Serialize)]
pub struct DetiTag {
    // DAB ETI(LI) Management
    /// CIF count (modulo 5 000) of the ETI frame - DLFC from FCTH / FCT
    pub cif_count: u16,
    pub timestamp: Option<EdiTimestamp>,
    pub figs: Vec<Fig>,
    /// all FIGs in the FIC, also those that are not decoded
    pub carried: Vec<CarriedFig>,
    /// number of FIBs in the FIC, and how many of them were discarded (CRC mismatch)
    pub fibs: usize,
    pub fib_errors: usize,
    pub rfudf: Vec<u8>,
}

impl DetiTag {
    pub fn from_bytes(data: &[u8]) -> Result<Self, TagError> {
        if data.len() < 8 {
            return Err(TagError::InvalidSize { l: data.len() });
        }

        let len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
        let _header = data[0..8].to_vec();
        let value = data[8..].to_vec();

        let has_atstf = (value[0] & 0x80) != 0;
        let has_ficf = (value[0] & 0x40) != 0;
        let has_rfudf = (value[0] & 0x20) != 0;

        let cif_count = (value[0] & 0x1F) as u16 * 250 + value[1] as u16;

        let _stat = value[2];
        let mid = value[3] >> 6;

        let fic_len = match (has_ficf, mid) {
            (true, 3) => 128, // Mode III
            (true, _) => 96,  // Modes I, II, and IV
            (false, _) => 0,
        };

        let len_atstf = if has_atstf { 8 } else { 0 };
        let len_rfudf = if has_rfudf { 3 } else { 0 };

        let len_calc = 2 + 4 + len_atstf + fic_len + len_rfudf;

        if len_calc * 8 != len {
            return Err(TagError::InvalidSize { l: len });
        }

        // log::debug!(
        //     "TAG_DETI: ATSTF: {} - FIC: {} - RFUD: {}",
        //     has_atstf,
        //     has_ficf,
        //     has_rfudf
        // );

        let timestamp = value
            .get(6..14)
            .filter(|_| has_atstf)
            .and_then(|v| v.try_into().ok())
            .map(EdiTimestamp::from_bytes);

        let mut fic = Fic::default();
        let rfudf = vec![]; // not decoded

        if has_ficf {
            let fic_start = 2 + 4 + if has_atstf { 8 } else { 0 };
            let fic_data = &value[fic_start..fic_start + fic_len];

            match FicDecoder::from_bytes(fic_data) {
                Ok(decoded) => fic = decoded,
                Err(e) => {
                    log::error!("Error decoding FIC: {:?}", e);
                }
            }
        }

        Ok(Self {
            cif_count,
            timestamp,
            figs: fic.figs,
            carried: fic.carried,
            fibs: fic.fibs,
            fib_errors: fic.fib_errors,
            rfudf,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct EstTag {
    pub len: usize,
    pub header: Vec<u8>,
    #[debug(skip)]
    pub value: Vec<u8>,
}

impl EstTag {
    pub fn from_bytes(data: &[u8]) -> Result<Self, TagError> {
        if data.len() < 8 {
            return Err(TagError::InvalidSize { l: data.len() });
        }

        let len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
        let header = data[0..8].to_vec();
        let value = data[8..].to_vec();

        // TODO: maybe add some checks?

        Ok(Self { len, header, value })
    }
}

// some tags seen on sat2edi - don't know what do do with them...
#[derive(Debug, Serialize)]
pub struct FsstTag {}

#[derive(Debug, Serialize)]
pub struct FpttTag {}

#[derive(Debug, Serialize)]
pub struct FsidTag {}

#[cfg(test)]
mod tests {
    use super::*;

    // deti tag without FIC
    fn timestamp(atst: Option<[u8; 8]>) -> Option<EdiTimestamp> {
        let mut value = vec![if atst.is_some() { 0x80 } else { 0 }, 0, 0xFF, 0x40, 0, 0];
        value.extend(atst.into_iter().flatten());
        let mut data = b"deti".to_vec();
        data.extend((value.len() as u32 * 8).to_be_bytes());
        data.extend(value);
        DetiTag::from_bytes(&data).unwrap().timestamp
    }

    fn atst(utco: u8, seconds: u32, tsta: u32) -> Option<[u8; 8]> {
        let [s0, s1, s2, s3] = seconds.to_be_bytes();
        let [_, t0, t1, t2] = tsta.to_be_bytes();
        Some([utco, s0, s1, s2, s3, t0, t1, t2])
    }

    #[test]
    fn decodes_absolute_timestamp() {
        // captured at 2026-12-17 T 12:20:34.6 UTC, in the burst of older frames after connecting
        let t = timestamp(atst(5, 850_825_238, 1_703_936)).unwrap();
        assert_eq!(t.offset_us(), Some(104_000));
        assert_eq!(t.unix_us(), Some(1_797_510_033_104_000));
    }

    #[test]
    fn relative_timestamp_has_no_absolute_time() {
        let t = timestamp(atst(0, 0, 1_048_576)).unwrap();
        assert_eq!(t.offset_us(), Some(64_000));
        assert_eq!(t.unix_us(), None);
    }

    #[test]
    fn ignores_missing_and_null_timestamps() {
        assert_eq!(timestamp(None), None);
        let t = timestamp(atst(5, 850_825_238, 0xFF_FFFF)).unwrap();
        assert_eq!((t.offset_us(), t.unix_us()), (None, None));
    }
}
