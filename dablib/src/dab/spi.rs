// Service and Programme Information - ETSI TS 102 371 / TS 102 818
//
// SPI is carried as a MOT carousel (directory mode). The carousel holds binary encoded
// SI / PI objects and multimedia objects (service logos) referenced by their ContentName.

pub mod binary;
pub mod model;

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use derive_more::Debug;
use serde::Serialize;

use super::datagroup::MscDataGroup;
use super::mot::carousel::{CarouselEvent, CarouselObject, MotCarousel};
use super::mot::{param, MotHeaderInfo};
use binary::Document;
use model::{Bearer, MultimediaKind, ProgrammeInformation, ServiceInformation};

// MOT content type / subtype of SPI objects (TS 102 371 table 11)
const CONTENT_TYPE_IMAGE: u8 = 2;
const CONTENT_TYPE_SPI: u8 = 7;
const SUBTYPE_SI: u16 = 0;
const SUBTYPE_PI: u16 = 1;
const PROFILE_BASIC: u8 = 0x01;

#[derive(Debug, Clone, Serialize)]
pub struct SpiServiceInformation {
    // sub-channel / packet address of the SPI service
    pub scid: u8,
    pub address: u16,
    // ScopeID - ECC and EId of the described ensemble ("e1.4401")
    pub scope_id: Option<String>,
    pub info: ServiceInformation,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpiProgrammeInformation {
    pub scid: u8,
    pub address: u16,
    // ScopeID - the service described by the schedule
    pub scope: Option<Bearer>,
    pub info: ProgrammeInformation,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpiServiceLogo {
    pub sid: u32,
    pub ecc: u8,
    pub kind: Option<MultimediaKind>,
    pub width: Option<u16>,
    pub height: Option<u16>,
    pub mimetype: String,
    pub content_name: String,
    pub md5: String,
    #[debug("{} bytes", data.len())]
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpiCarouselStatus {
    pub scid: u8,
    pub address: u16,
    pub objects: usize,
    pub received: usize,
    // objects whose body does not match their content type (e.g. a logo that is no image)
    pub invalid: usize,
}

// any complete object of the carousel, undecoded and unvalidated
#[derive(Debug, Clone, Serialize)]
pub struct SpiRawObject {
    pub scid: u8,
    pub address: u16,
    pub transport_id: u16,
    pub content_name: Option<String>,
    // MOT ContentType / ContentSubType, e.g. "2/3" (PNG) or "7/0" (SI)
    pub content_type: String,
    #[debug("{} bytes", body.len())]
    pub body: Vec<u8>,
}

impl SpiRawObject {
    /// content detected from the first bytes of the body
    pub fn detected(&self) -> &'static str {
        match self.body.as_slice() {
            [0x89, b'P', b'N', b'G', ..] => "png",
            [0xFF, 0xD8, 0xFF, ..] => "jpeg",
            [b'G', b'I', b'F', b'8', ..] => "gif",
            [0x03, ..] => "spi-service-information",
            [0x02, ..] => "spi-epg",
            body if body.trim_ascii_start().starts_with(b"<") => "html/xml",
            _ => "unknown",
        }
    }
}

// content of the carousel as announced by its MOT directory, sent once per version
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpiDirectory {
    pub scid: u8,
    pub address: u16,
    pub transport_id: u16,
    pub entries: Vec<SpiDirectoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpiDirectoryEntry {
    pub transport_id: u16,
    pub content_name: Option<String>,
    // see SpiRawObject
    pub content_type: String,
    pub size: usize,
}

#[derive(Debug, Clone)]
pub enum SpiEvent {
    Directory(SpiDirectory),
    ServiceInformation(SpiServiceInformation),
    ProgrammeInformation(SpiProgrammeInformation),
    ServiceLogo(SpiServiceLogo),
    CarouselStatus(SpiCarouselStatus),
    RawObject(SpiRawObject),
}

#[derive(Debug, Clone)]
struct Image {
    mimetype: String,
    md5: String,
    #[debug("{} bytes", data.len())]
    data: Vec<u8>,
}

#[derive(Debug)]
pub struct SpiDecoder {
    scid: u8,
    address: u16,
    carousel: MotCarousel,
    // images by ContentName
    images: HashMap<String, Image>,
    invalid: HashSet<String>,
    // latest SI per ScopeID
    service_information: Vec<(Option<String>, ServiceInformation)>,
    // (SId, ContentName, md5) of logos already emitted
    logos_emitted: HashSet<(u32, String, String)>,
    status: Option<SpiCarouselStatus>,
}

impl SpiDecoder {
    pub fn new(scid: u8, address: u16) -> Self {
        Self {
            scid,
            address,
            carousel: MotCarousel::new(),
            images: HashMap::new(),
            invalid: HashSet::new(),
            service_information: Vec::new(),
            logos_emitted: HashSet::new(),
            status: None,
        }
    }

    pub fn feed(&mut self, dg: &MscDataGroup) -> Vec<SpiEvent> {
        let mut events = Vec::new();

        for event in self.carousel.feed(dg) {
            match event {
                CarouselEvent::Directory(directory) => {
                    let names: HashSet<&str> = directory
                        .entries
                        .iter()
                        .filter_map(|(_, h)| h.content_name.as_deref())
                        .collect();

                    // drop objects that are no longer part of the carousel
                    self.images.retain(|name, _| names.contains(name.as_str()));
                    self.invalid.retain(|name| names.contains(name.as_str()));
                    self.logos_emitted
                        .retain(|(_, name, _)| names.contains(name.as_str()));

                    events.push(SpiEvent::Directory(SpiDirectory {
                        scid: self.scid,
                        address: self.address,
                        transport_id: directory.transport_id,
                        entries: directory
                            .entries
                            .iter()
                            .map(|(transport_id, header)| SpiDirectoryEntry {
                                transport_id: *transport_id,
                                content_name: header.content_name.clone(),
                                content_type: content_type(header),
                                size: header.body_size,
                            })
                            .collect(),
                    }));
                }
                CarouselEvent::Object(object) => self.handle_object(object, &mut events),
            }
        }

        self.update_status(&mut events);
        events
    }

    fn handle_object(&mut self, object: CarouselObject, events: &mut Vec<SpiEvent>) {
        let header = &object.header;
        let name = header.content_name.clone().unwrap_or_default();

        events.push(SpiEvent::RawObject(SpiRawObject {
            scid: self.scid,
            address: self.address,
            transport_id: object.transport_id,
            content_name: header.content_name.clone(),
            content_type: content_type(header),
            body: object.body.clone(),
        }));

        if header.scrambled || header.compressed {
            log::debug!("SPI: skipping scrambled / compressed object {:?}", name);
            return;
        }

        match (header.content_type, header.content_subtype) {
            (CONTENT_TYPE_SPI, subtype) => {
                // only basic profile objects - advanced ones carry a ProfileSubset parameter
                if let Some(profiles) = header.param(param::PROFILE_SUBSET) {
                    if !profiles.contains(&PROFILE_BASIC) {
                        return;
                    }
                }

                let doc = match Document::decode(&object.body) {
                    Ok(doc) => doc,
                    Err(e) => {
                        log::warn!("SPI: invalid binary object {:?}: {}", name, e);
                        self.invalid.insert(name);
                        return;
                    }
                };

                match subtype {
                    SUBTYPE_SI => {
                        let scope_id = header
                            .param(param::SCOPE_ID)
                            .filter(|s| s.len() == 3)
                            .map(|s| format!("{:02x}.{:02x}{:02x}", s[0], s[1], s[2]));
                        let info = ServiceInformation::from_document(&doc);

                        log::debug!(
                            "SPI: SI {:?} - scope {:?} - {} services",
                            name,
                            scope_id,
                            info.services.len()
                        );

                        match self
                            .service_information
                            .iter_mut()
                            .find(|(s, _)| *s == scope_id)
                        {
                            Some(entry) => entry.1 = info.clone(),
                            None => self
                                .service_information
                                .push((scope_id.clone(), info.clone())),
                        }

                        events.push(SpiEvent::ServiceInformation(SpiServiceInformation {
                            scid: self.scid,
                            address: self.address,
                            scope_id,
                            info,
                        }));
                        self.emit_logos(events);
                    }
                    SUBTYPE_PI => {
                        let Some(info) = ProgrammeInformation::from_document(&doc) else {
                            self.invalid.insert(name);
                            return;
                        };
                        let scope = header
                            .param(param::SCOPE_ID)
                            .and_then(Bearer::from_dab_bytes);

                        events.push(SpiEvent::ProgrammeInformation(SpiProgrammeInformation {
                            scid: self.scid,
                            address: self.address,
                            scope,
                            info,
                        }));
                    }
                    // group information is not decoded
                    _ => {}
                }
            }
            (CONTENT_TYPE_IMAGE, _) => {
                let Some(mimetype) = sniff_image(&object.body) else {
                    if self.invalid.insert(name.clone()) {
                        log::warn!(
                            "SPI: object {:?} ({} bytes) is not a valid image",
                            name,
                            object.body.len()
                        );
                    }
                    return;
                };

                let md5 = md5::compute(&object.body).iter().fold(
                    String::with_capacity(32),
                    |mut s, b| {
                        let _ = write!(s, "{:02x}", b);
                        s
                    },
                );

                self.images.insert(
                    name,
                    Image {
                        mimetype: mimetype.to_string(),
                        md5,
                        data: object.body,
                    },
                );
                self.emit_logos(events);
            }
            _ => {}
        }
    }

    // emit logos for all SI services whose image is available
    fn emit_logos(&mut self, events: &mut Vec<SpiEvent>) {
        for (_, si) in &self.service_information {
            for service in &si.services {
                // one logo event per unique ECC / SId of the service
                let mut ids: Vec<(u8, u32)> = service
                    .bearers
                    .iter()
                    .filter_map(|b| match b {
                        Bearer::Dab { ecc, sid, .. } => Some((*ecc, *sid)),
                        _ => None,
                    })
                    .collect();
                ids.sort_unstable();
                ids.dedup();

                for mm in &service.multimedia {
                    let Some(name) = &mm.url else { continue };
                    let Some(image) = self.images.get(name) else {
                        continue;
                    };

                    for &(ecc, sid) in &ids {
                        let key = (sid, name.clone(), image.md5.clone());
                        if !self.logos_emitted.insert(key) {
                            continue;
                        }
                        events.push(SpiEvent::ServiceLogo(SpiServiceLogo {
                            sid,
                            ecc,
                            kind: mm.kind,
                            width: mm.width,
                            height: mm.height,
                            mimetype: image.mimetype.clone(),
                            content_name: name.clone(),
                            md5: image.md5.clone(),
                            data: image.data.clone(),
                        }));
                    }
                }
            }
        }
    }

    fn update_status(&mut self, events: &mut Vec<SpiEvent>) {
        let Some(directory) = self.carousel.directory() else {
            return;
        };

        let status = SpiCarouselStatus {
            scid: self.scid,
            address: self.address,
            objects: directory.entries.len(),
            received: self.carousel.delivered(),
            invalid: self.invalid.len(),
        };

        if self.status.as_ref() != Some(&status) {
            self.status = Some(status.clone());
            events.push(SpiEvent::CarouselStatus(status));
        }
    }
}

fn content_type(header: &MotHeaderInfo) -> String {
    format!("{}/{}", header.content_type, header.content_subtype)
}

fn sniff_image(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF8") {
        Some("image/gif")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::calc_crc16_ccitt;

    fn header(body_size: usize, ct: u8, cst: u16, name: &str) -> Vec<u8> {
        let mut ext = vec![0xC0 | param::CONTENT_NAME, (name.len() + 1) as u8, 0x00];
        ext.extend(name.as_bytes());
        let hs = 7 + ext.len();
        let mut h = vec![
            (body_size >> 20) as u8,
            (body_size >> 12) as u8,
            (body_size >> 4) as u8,
            ((body_size as u8) << 4) | ((hs >> 9) as u8 & 0x0F),
            (hs >> 1) as u8,
            ((hs as u8 & 1) << 7) | (ct << 1) | (cst >> 8) as u8,
            cst as u8,
        ];
        h.extend(ext);
        h
    }

    fn dg(ty: u8, tid: u16, payload: &[u8]) -> MscDataGroup {
        let mut d = vec![0x70 | ty, 0x00, 0x80, 0x00, 0x12];
        d.extend(tid.to_be_bytes());
        d.extend((payload.len() as u16).to_be_bytes());
        d.extend(payload);
        let crc = calc_crc16_ccitt(&d);
        d.extend(crc.to_be_bytes());
        MscDataGroup::from_bytes(&d)
    }

    // <serviceInformation><ensemble id=e1.4401><service>
    //   <bearer id=dab:4e1.4401.4f32.0/> <mediaDescription><multimedia url=a.png type=square/>
    //   <mediaDescription><multimedia url=b.png type=rectangle/>
    fn si() -> Vec<u8> {
        let mm = |name: &[u8], kind: u8| {
            let mut m = vec![0x82, name.len() as u8];
            m.extend(name);
            m.extend([0x83, 0x01, kind]);
            let mut md = vec![0x13, (m.len() + 2) as u8, 0x2B, m.len() as u8];
            md.extend(m);
            md
        };
        let mut service = vec![0x29, 0x08, 0x80, 0x06, 0x40, 0xE1, 0x44, 0x01, 0x4F, 0x32];
        service.extend(mm(b"a.png", 0x04));
        service.extend(mm(b"b.png", 0x06));
        let mut ensemble = vec![0x80, 0x03, 0xE1, 0x44, 0x01, 0x28, service.len() as u8];
        ensemble.extend(service);
        let mut root = vec![0x26, ensemble.len() as u8];
        root.extend(ensemble);
        let mut si = vec![0x03, root.len() as u8];
        si.extend(root);
        si
    }

    #[test]
    fn emits_logos_and_rejects_non_image_bodies() {
        let png = b"\x89PNG\r\n\x1a\n-image-".to_vec();
        let html = b"<!DOCTYPE html><title>login</title>".to_vec();
        let si = si();

        let mut dir = vec![0; 13];
        dir[4..6].copy_from_slice(&3u16.to_be_bytes());
        for (tid, h) in [
            (1u16, header(si.len(), 7, 0, "SI.xml")),
            (2, header(png.len(), 2, 3, "a.png")),
            (3, header(html.len(), 2, 3, "b.png")),
        ] {
            dir.extend(tid.to_be_bytes());
            dir.extend(h);
        }
        let size = dir.len() as u32;
        dir[0..4].copy_from_slice(&size.to_be_bytes());

        let mut spi = SpiDecoder::new(30, 1);
        let mut events = spi.feed(&dg(6, 100, &dir));
        events.extend(spi.feed(&dg(4, 2, &png)));
        events.extend(spi.feed(&dg(4, 3, &html)));
        events.extend(spi.feed(&dg(4, 1, &si)));

        let logos: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                SpiEvent::ServiceLogo(l) => Some(l),
                _ => None,
            })
            .collect();

        assert_eq!(logos.len(), 1);
        assert_eq!((logos[0].ecc, logos[0].sid), (0xE1, 0x4F32));
        assert_eq!(logos[0].kind, Some(MultimediaKind::LogoColourSquare));
        assert_eq!(logos[0].mimetype, "image/png");
        assert_eq!(logos[0].data, png);

        let Some(SpiEvent::CarouselStatus(status)) = events
            .iter()
            .rev()
            .find(|e| matches!(e, SpiEvent::CarouselStatus(_)))
        else {
            panic!("no status");
        };
        assert_eq!((status.objects, status.received, status.invalid), (3, 3, 1));
    }
}
