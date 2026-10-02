pub mod carousel;

use super::datagroup::MscDataGroup;
use crate::dab::bus::{emit_event, DabEvent};
use md5::compute;
use serde::Serialize;
use std::fmt::Write;

// MOT parameter ids (ETSI EN 301 234 clause 6.3, TS 101 499, TS 102 371)
pub mod param {
    pub const CONTENT_NAME: u8 = 0x0C;
    pub const COMPRESSION_TYPE: u8 = 0x11;
    pub const PROFILE_SUBSET: u8 = 0x21;
    pub const CA_INFO: u8 = 0x23;
    // SLS
    pub const CLICK_THROUGH_URL: u8 = 0x27;
    pub const ALTERNATIVE_LOCATION_URL: u8 = 0x28;
    // SPI
    pub const SCOPE_START: u8 = 0x25;
    pub const SCOPE_END: u8 = 0x26;
    pub const SCOPE_ID: u8 = 0x27;
}

#[derive(Debug, Clone, PartialEq)]
pub struct MotParam {
    pub id: u8,
    pub data: Vec<u8>,
}

// MOT header information: header core and header extension (EN 301 234 clause 6)
// the same structure is used in MOT header mode and in MOT directory entries.
#[derive(Debug, Clone, PartialEq)]
pub struct MotHeaderInfo {
    pub header_size: usize,
    pub body_size: usize,
    pub content_type: u8,
    pub content_subtype: u16,
    pub params: Vec<MotParam>,
    // common parameters
    pub content_name: Option<String>,
    pub compressed: bool,
    pub scrambled: bool,
}

impl MotHeaderInfo {
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 7 {
            return None;
        }

        // body size: 28 bits, header size: 13 bits
        let body_size = (u32::from_be_bytes([data[0], data[1], data[2], data[3]]) >> 4) as usize;
        let header_size = (((data[3] & 0x0F) as usize) << 9)
            | ((data[4] as usize) << 1)
            | ((data[5] as usize) >> 7);

        // content type: 6 bits, content subtype: 9 bits
        let content_type = (data[5] >> 1) & 0x3F;
        let content_subtype = (((data[5] & 0x01) as u16) << 8) | data[6] as u16;

        if header_size < 7 || header_size > data.len() {
            return None;
        }

        let params = parse_params(&data[7..header_size])?;

        let content_name = params
            .iter()
            .find(|p| p.id == param::CONTENT_NAME && p.data.len() > 1)
            // first byte: character set indicator + rfa
            .map(|p| String::from_utf8_lossy(&p.data[1..]).to_string());

        let compressed = params.iter().any(|p| p.id == param::COMPRESSION_TYPE);
        let scrambled = params.iter().any(|p| p.id == param::CA_INFO);

        Some(Self {
            header_size,
            body_size,
            content_type,
            content_subtype,
            params,
            content_name,
            compressed,
            scrambled,
        })
    }

    pub fn param(&self, id: u8) -> Option<&[u8]> {
        self.params
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.data.as_slice())
    }
}

// parse a sequence of MOT parameters (PLI / ParamId / DataField)
pub fn parse_params(data: &[u8]) -> Option<Vec<MotParam>> {
    let mut params = Vec::new();
    let mut n = 0;

    while n < data.len() {
        let pli = data[n] >> 6;
        let id = data[n] & 0x3F;
        n += 1;

        let len = match pli {
            0 => 0,
            1 => 1,
            2 => 4,
            _ => {
                let mut len = (*data.get(n)? & 0x7F) as usize;
                if data[n] & 0x80 != 0 {
                    n += 1;
                    len = (len << 8) | *data.get(n)? as usize;
                }
                n += 1;
                len
            }
        };

        if n + len > data.len() {
            return None;
        }

        params.push(MotParam {
            id,
            data: data[n..n + len].to_vec(),
        });
        n += len;
    }

    Some(params)
}

#[derive(Debug, Serialize)]
pub struct MotHeader {
    pub scid: u8,
}

#[derive(Debug, Serialize)]
pub struct MotImage {
    pub scid: u8,
    pub mimetype: String,
    #[serde(serialize_with = "MotImage::serialize_md5")]
    pub md5: [u8; 16],
    pub len: usize,
    pub data: Vec<u8>,
    pub click_through_url: Option<String>,
    pub alternative_location_url: Option<String>,
}

impl MotImage {
    pub fn new(
        scid: u8,
        kind: u16,
        data: Vec<u8>,
        click_through_url: Option<String>,
        alternative_location_url: Option<String>,
    ) -> Self {
        let mimetype = match kind {
            1 => "image/jpeg",
            3 => "image/png",
            _ => {
                log::warn!("MOT unknown image type: {}", kind);
                "application/octet-stream"
            }
        }
        .to_string();

        let hash = compute(&data).into();

        Self {
            scid,
            mimetype,
            md5: hash,
            len: data.len(),
            data,
            click_through_url,
            alternative_location_url,
        }
    }

    pub fn md5_hex(&self) -> String {
        let mut s = String::with_capacity(self.md5.len() * 2);
        for b in &self.md5 {
            write!(&mut s, "{:02x}", b).unwrap();
        }
        s
    }

    fn serialize_md5<S>(md5: &[u8; 16], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut hex = String::with_capacity(32);
        for b in md5 {
            write!(&mut hex, "{:02x}", b).unwrap();
        }
        serializer.serialize_str(&hex)
    }
}

#[derive(Debug)]
pub struct MotObject {
    #[allow(dead_code)]
    scid: u8,
    // raw values
    pub transport_id: u16,
    pub header: Vec<u8>,
    pub body: Vec<u8>,
    pub header_complete: bool,
    pub body_complete: bool,

    // available after parsing
    // primary MOT header
    pub body_size: Option<usize>,
    pub content_type: Option<u8>,
    pub content_subtype: Option<u16>,
    // extension headers
    pub content_name: Option<String>,
    pub click_through_url: Option<String>,
    pub alternative_location_url: Option<String>,
}

impl MotObject {
    pub fn new(scid: u8, transport_id: u16) -> Self {
        Self {
            scid,
            transport_id,
            header: Vec::new(),
            body: Vec::new(),
            header_complete: false,
            body_complete: false,
            body_size: None,
            content_type: None,
            content_subtype: None,
            content_name: None,
            click_through_url: None,
            alternative_location_url: None,
        }
    }

    pub fn is_complete(&self) -> bool {
        self.header_complete && self.body_complete
    }

    pub fn parse_header(&mut self) {
        let Some(info) = MotHeaderInfo::parse(&self.header) else {
            log::warn!("[{:>2}] MOT header invalid, skipping", self.scid);
            return;
        };

        // SLS specific parameters (ETSI TS 101 499)
        let url = |id| {
            info.param(id)
                .filter(|v| v.len() > 1)
                .map(|v| String::from_utf8_lossy(v).to_string())
        };
        self.click_through_url = url(param::CLICK_THROUGH_URL);
        self.alternative_location_url = url(param::ALTERNATIVE_LOCATION_URL);

        if info.scrambled {
            log::warn!("MOT CAInfo: scrambled > ignored");
        }
        if info.compressed {
            log::warn!("MOT compressed > ignored");
        }

        log::debug!(
            "[{:>2}] MOT header: body_size={}, content_type={}, content_subtype={} - name: {:?}",
            self.scid,
            info.body_size,
            info.content_type,
            info.content_subtype,
            info.content_name,
        );

        if info.content_type != 2 {
            log::warn!("MOT unknown content type: {}", info.content_type);
        }

        self.body_size = Some(info.body_size);
        self.content_type = Some(info.content_type);
        self.content_subtype = Some(info.content_subtype);
        self.content_name = info.content_name;
    }
}

#[derive(Debug)]
pub struct MotDecoder {
    scid: u8,
    pub current: Option<MotObject>,
}

impl MotDecoder {
    pub fn new(scid: u8) -> Self {
        Self {
            scid,
            current: None,
        }
    }
    pub fn feed(&mut self, dg: &MscDataGroup) {
        if !dg.is_valid || !dg.segment_flag {
            return;
        }

        if dg.data_field.len() < 3 {
            log::warn!("MOT data too short: {} bytes", dg.data_field.len());
            return;
        }

        // log::debug!("MOT DG: {:#?}", dg);

        let seg_type = dg.seg_type;
        let transport_id = dg.transport_id.unwrap_or(0);
        let data = &dg.data_field[2..];

        // log::debug!("MOT DG: type = {} - id = {} - data = {} bytes", seg_type, transport_id, data.len());

        match seg_type {
            3 => {
                // start new MOT object on header
                // log::debug!("MOT: header: {} bytes", data.len());

                let mut obj = MotObject::new(self.scid, transport_id);
                obj.header.extend_from_slice(data);
                obj.header_complete = dg.last_flag;

                if obj.header_complete {
                    obj.parse_header();

                    emit_event(DabEvent::MotHeaderReceived(MotHeader { scid: self.scid }));

                    log::trace!(
                        "[{:>2}] MOT header complete: {} bytes - {:?}",
                        self.scid,
                        obj.header.len(),
                        obj.content_name
                    );
                }

                self.current = Some(obj);
            }

            4 => {
                if let Some(ref mut obj) = self.current {
                    if obj.transport_id != transport_id {
                        log::warn!(
                            "MOT: transport_id mismatch (got {}, expected {})",
                            transport_id,
                            obj.transport_id
                        );
                        return;
                    }

                    // log::debug!("MOT: body: {} bytes", data.len());

                    obj.body.extend_from_slice(data);
                    obj.body_complete = dg.last_flag;

                    if obj.is_complete() {
                        log::debug!(
                            "[{:>2}] MOT object complete: Header = {} bytes, Body = {} bytes",
                            self.scid,
                            obj.header.len(),
                            obj.body.len()
                        );

                        // log::debug!(
                        //     "[{:2}] MOT: Header = {} bytes, Body = {} bytes",
                        //     self.scid,
                        //     obj.header.len(),
                        //     obj.body.len()
                        // );

                        match obj.content_type {
                            Some(2) => {
                                let mot_image = MotImage::new(
                                    self.scid,
                                    obj.content_subtype.unwrap_or(0),
                                    obj.body.clone(),
                                    obj.click_through_url.clone(),
                                    obj.alternative_location_url.clone(),
                                );
                                emit_event(DabEvent::MotImageReceived(mot_image));
                            }
                            _ => {
                                log::warn!(
                                    "MOT unknown content type: {}",
                                    obj.content_type.unwrap_or(0)
                                );
                            }
                        }

                        self.current = None;
                    } else {
                        log::trace!(
                            "[{:>2}] MOT body segment: received {} of total {} bytes",
                            self.scid,
                            obj.body.len(),
                            obj.body_size.unwrap_or(0)
                        );
                    }
                } else {
                    // if we start extracting in the middle of a transmission
                    // log::debug!("MOT: body segment received without active header");
                }
            }

            _ => {
                log::debug!("MOT: skipping unsupported seg_type {}", seg_type);
            }
        }
    }
}
