use derive_more::Debug;
use log;
use serde::Serialize;
use thiserror::Error;

use super::fic::{Fic, FicDecoder, Fig};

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

// tags we care about
#[derive(Debug, Serialize)]
pub struct DetiTag {
    // DAB ETI(LI) Management
    /// CIF count (modulo 5 000) of the ETI frame - DLFC from FCTH / FCT
    pub cif_count: u16,
    pub atstf: Vec<u8>,
    pub figs: Vec<Fig>,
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

        // just dummy values for now
        let atstf = vec![];
        let mut fic = Fic::default();
        let rfudf = vec![];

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
            atstf,
            figs: fic.figs,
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
