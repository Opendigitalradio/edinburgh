// SPI basic profile data model (ETSI TS 102 371 annex A, D, E, F)

use serde::Serialize;
use std::fmt;

use super::binary::{Document, Element};

// element tags (annex D)
mod tag {
    pub const SHORT_NAME: u8 = 0x10;
    pub const MEDIUM_NAME: u8 = 0x11;
    pub const LONG_NAME: u8 = 0x12;
    pub const MEDIA_DESCRIPTION: u8 = 0x13;
    pub const GENRE: u8 = 0x14;
    pub const LINK: u8 = 0x18;
    pub const LOCATION: u8 = 0x19;
    pub const SHORT_DESCRIPTION: u8 = 0x1A;
    pub const LONG_DESCRIPTION: u8 = 0x1B;
    pub const PROGRAMME: u8 = 0x1C;
    pub const SCHEDULE: u8 = 0x21;
    pub const SCOPE: u8 = 0x24;
    pub const SERVICE_SCOPE: u8 = 0x25;
    pub const ENSEMBLE: u8 = 0x26;
    pub const SERVICE: u8 = 0x28;
    pub const SERVICE_BEARER: u8 = 0x29;
    pub const MULTIMEDIA: u8 = 0x2B;
    pub const TIME: u8 = 0x2C;
    pub const LOCATION_BEARER: u8 = 0x2D;
    pub const RADIODNS: u8 = 0x31;
}

const MJD_UNIX_EPOCH: i64 = 40587;

/// Point in time: UTC as unix timestamp, plus the local time offset if signalled
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SpiTime {
    pub utc: i64,
    pub lto_minutes: Option<i16>,
}

impl SpiTime {
    // timepoint type (TS 102 371 clause 5.4.5.2)
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 4 {
            return None;
        }

        let mjd =
            (((data[0] & 0x7F) as i64) << 10) | ((data[1] as i64) << 2) | (data[2] >> 6) as i64;
        let lto_flag = data[2] & 0x10 != 0;
        let utc_flag = data[2] & 0x08 != 0;

        // UTC: hours (5 bits) starting at bit 2 of byte 2
        let hours = (((data[2] & 0x07) << 2) | (data[3] >> 6)) as i64;
        let minutes = (data[3] & 0x3F) as i64;

        let (seconds, lto_offset) = if utc_flag {
            if data.len() < 6 {
                return None;
            }
            ((data[4] >> 2) as i64, 6)
        } else {
            (0, 4)
        };

        let lto_minutes = if lto_flag {
            let lto = *data.get(lto_offset)?;
            let half_hours = (lto & 0x1F) as i16;
            let sign = if lto & 0x20 != 0 { -1 } else { 1 };
            Some(sign * half_hours * 30)
        } else {
            None
        };

        Some(Self {
            utc: (mjd - MJD_UNIX_EPOCH) * 86400 + hours * 3600 + minutes * 60 + seconds,
            lto_minutes,
        })
    }
}

/// bearerURI (TS 102 371 clause 5.4.5.1)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Bearer {
    Dab {
        ecc: u8,
        eid: u16,
        sid: u32,
        scids: u8,
    },
    Drm {
        sid: u32,
    },
    Url {
        url: String,
    },
}

impl Bearer {
    pub fn from_dab_bytes(data: &[u8]) -> Option<Self> {
        // b6: Ens flag, b5: X-PAD flag, b4: SId flag (32-bit SId), b3..b0: SCIdS
        let flags = *data.first()?;
        let sid_len = if flags & 0x10 != 0 { 4 } else { 2 };
        let ids = data.get(1..4 + sid_len)?;
        Some(Bearer::Dab {
            ecc: ids[0],
            eid: u16::from_be_bytes([ids[1], ids[2]]),
            sid: ids[3..].iter().fold(0, |acc, &b| (acc << 8) | b as u32),
            scids: flags & 0x0F,
        })
    }

    fn from_element(doc: &Document, e: &Element) -> Option<Self> {
        if let Some(id) = e.attr(0x80) {
            // DAB bearers are 6 or 8 bytes, DRM bearers 3 bytes
            return match id.len() {
                3 => Some(Bearer::Drm {
                    sid: u32::from_be_bytes([0, id[0], id[1], id[2]]),
                }),
                _ => Self::from_dab_bytes(id),
            };
        }
        e.attr(0x82).map(|url| Bearer::Url {
            url: doc.string(url),
        })
    }
}

impl Bearer {
    /// GCC - country id (from the SId) followed by the ECC, e.g. 0x4e1
    pub fn gcc(&self) -> Option<u16> {
        match self {
            Bearer::Dab { ecc, sid, .. } => {
                // 16-bit SId: country id in b15..b12 - 32-bit SId: ECC, country id in b23..b20
                let country = if *sid > 0xFFFF {
                    (sid >> 20) & 0x0F
                } else {
                    sid >> 12
                };
                Some(((country as u16) << 8) | *ecc as u16)
            }
            _ => None,
        }
    }
}

impl fmt::Display for Bearer {
    // bearerURI of TS 103 270 (referenced by TS 102 818): dab:<gcc>.<eid>.<sid>.<scids>
    // e.g. "dab:4e1.4401.4f32.0"
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Bearer::Dab {
                eid, sid, scids, ..
            } => {
                let width = if *sid > 0xFFFF { 8 } else { 4 };
                write!(
                    f,
                    "dab:{:03x}.{:04x}.{:0width$x}.{:x}",
                    self.gcc().unwrap_or_default(),
                    eid,
                    sid,
                    scids
                )
            }
            Bearer::Drm { sid } => write!(f, "drm:{:06x}", sid),
            Bearer::Url { url } => write!(f, "{}", url),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MultimediaKind {
    LogoUnrestricted,
    LogoColourSquare,
    LogoColourRectangle,
    Unknown,
}

impl fmt::Display for MultimediaKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MultimediaKind::LogoUnrestricted => "logo_unrestricted",
            MultimediaKind::LogoColourSquare => "logo_colour_square",
            MultimediaKind::LogoColourRectangle => "logo_colour_rectangle",
            MultimediaKind::Unknown => "unknown",
        })
    }
}

impl From<u8> for MultimediaKind {
    // annex F, table F.1 - the annex C.1 example has square and rectangle swapped
    fn from(value: u8) -> Self {
        match value {
            0x02 => MultimediaKind::LogoUnrestricted,
            0x04 => MultimediaKind::LogoColourSquare,
            0x06 => MultimediaKind::LogoColourRectangle,
            _ => MultimediaKind::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Multimedia {
    // ContentName of the object in the MOT carousel (or an URL)
    pub url: Option<String>,
    pub mimetype: Option<String>,
    pub kind: Option<MultimediaKind>,
    pub width: Option<u16>,
    pub height: Option<u16>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Names {
    pub short_name: Option<String>,
    pub medium_name: Option<String>,
    pub long_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Link {
    pub uri: Option<String>,
    pub mimetype: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RadioDns {
    pub fqdn: Option<String>,
    pub service_identifier: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MediaDescriptions {
    pub short_description: Option<String>,
    pub long_description: Option<String>,
    pub multimedia: Vec<Multimedia>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SiEnsemble {
    pub ecc: Option<u8>,
    pub eid: Option<u16>,
    pub names: Names,
    pub multimedia: Vec<Multimedia>,
    pub links: Vec<Link>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SiService {
    pub bearers: Vec<Bearer>,
    pub names: Names,
    pub short_description: Option<String>,
    pub long_description: Option<String>,
    pub multimedia: Vec<Multimedia>,
    pub genres: Vec<String>,
    pub links: Vec<Link>,
    pub radiodns: Option<RadioDns>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServiceInformation {
    pub version: Option<u16>,
    pub creation_time: Option<SpiTime>,
    pub originator: Option<String>,
    pub service_provider: Option<String>,
    pub default_language: Option<String>,
    pub ensemble: Option<SiEnsemble>,
    pub services: Vec<SiService>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProgrammeLocation {
    pub time: Option<SpiTime>,
    pub duration: Option<u16>,
    pub bearers: Vec<Bearer>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Programme {
    pub id: Option<String>,
    pub short_id: Option<u32>,
    pub version: Option<u16>,
    pub names: Names,
    pub short_description: Option<String>,
    pub long_description: Option<String>,
    pub multimedia: Vec<Multimedia>,
    pub locations: Vec<ProgrammeLocation>,
    pub genres: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProgrammeInformation {
    pub version: Option<u16>,
    pub creation_time: Option<SpiTime>,
    pub default_language: Option<String>,
    pub scope_start: Option<SpiTime>,
    pub scope_end: Option<SpiTime>,
    pub scope_services: Vec<Bearer>,
    pub programmes: Vec<Programme>,
}

fn uint(data: &[u8]) -> Option<u32> {
    if data.is_empty() || data.len() > 4 {
        return None;
    }
    Some(data.iter().fold(0, |acc, &b| (acc << 8) | b as u32))
}

fn uint16(data: Option<&[u8]>) -> Option<u16> {
    data.and_then(uint).and_then(|v| u16::try_from(v).ok())
}

fn string(doc: &Document, data: Option<&[u8]>) -> Option<String> {
    data.map(|d| doc.string(d))
}

fn names(e: &Element) -> Names {
    // the first name of each kind (ignoring further xml:lang variants)
    let name = |t| e.child(t).and_then(|n| n.cdata.clone());
    Names {
        short_name: name(tag::SHORT_NAME),
        medium_name: name(tag::MEDIUM_NAME),
        long_name: name(tag::LONG_NAME),
    }
}

fn media_descriptions(doc: &Document, e: &Element) -> MediaDescriptions {
    let mut md = MediaDescriptions::default();
    for d in e.children(tag::MEDIA_DESCRIPTION) {
        for c in &d.children {
            match c.tag {
                tag::SHORT_DESCRIPTION if md.short_description.is_none() => {
                    md.short_description = c.cdata.clone()
                }
                tag::LONG_DESCRIPTION if md.long_description.is_none() => {
                    md.long_description = c.cdata.clone()
                }
                tag::MULTIMEDIA => md.multimedia.push(Multimedia {
                    mimetype: string(doc, c.attr(0x80)),
                    url: string(doc, c.attr(0x82)),
                    kind: c.attr(0x83).and_then(|v| v.first()).map(|&v| v.into()),
                    width: uint16(c.attr(0x84)),
                    height: uint16(c.attr(0x85)),
                }),
                _ => {}
            }
        }
    }
    md
}

fn links(doc: &Document, e: &Element) -> Vec<Link> {
    e.children(tag::LINK)
        .map(|l| Link {
            uri: string(doc, l.attr(0x80)),
            mimetype: string(doc, l.attr(0x81)),
            description: string(doc, l.attr(0x83)),
        })
        .collect()
}

fn genres(e: &Element) -> Vec<String> {
    // href (clause 5.4.5.4): CS (4 bits), rfu (4 bits), up to three levels - e.g. "3.6.10"
    e.children(tag::GENRE)
        .filter_map(|g| g.attr(0x80))
        .filter(|h| !h.is_empty() && (1..=8).contains(&(h[0] >> 4)))
        .map(|h| {
            std::iter::once(h[0] >> 4)
                .chain(h[1..].iter().copied())
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(".")
        })
        .collect()
}

fn bearers(doc: &Document, e: &Element, bearer_tag: u8) -> Vec<Bearer> {
    e.children(bearer_tag)
        .filter_map(|b| Bearer::from_element(doc, b))
        .collect()
}

impl ServiceInformation {
    pub fn from_document(doc: &Document) -> Self {
        let root = &doc.root;

        let service = |s: &Element| {
            let md = media_descriptions(doc, s);
            SiService {
                bearers: bearers(doc, s, tag::SERVICE_BEARER),
                names: names(s),
                short_description: md.short_description,
                long_description: md.long_description,
                multimedia: md.multimedia,
                genres: genres(s),
                links: links(doc, s),
                radiodns: s.child(tag::RADIODNS).map(|r| RadioDns {
                    fqdn: string(doc, r.attr(0x80)),
                    service_identifier: string(doc, r.attr(0x81)),
                }),
            }
        };

        let ensemble_element = root.child(tag::ENSEMBLE);

        let ensemble = ensemble_element.map(|e| {
            let id = e.attr(0x80).filter(|id| id.len() == 3);
            SiEnsemble {
                ecc: id.map(|id| id[0]),
                eid: id.map(|id| u16::from_be_bytes([id[1], id[2]])),
                names: names(e),
                multimedia: media_descriptions(doc, e).multimedia,
                links: links(doc, e),
            }
        });

        // DAB: services are children of ensemble - DRM: of serviceInformation
        let services = ensemble_element
            .unwrap_or(root)
            .children(tag::SERVICE)
            .map(service)
            .collect();

        Self {
            version: uint16(root.attr(0x80)),
            creation_time: root.attr(0x81).and_then(SpiTime::from_bytes),
            originator: string(doc, root.attr(0x82)),
            service_provider: string(doc, root.attr(0x83)),
            default_language: doc.default_language.clone(),
            ensemble,
            services,
        }
    }
}

impl ProgrammeInformation {
    pub fn from_document(doc: &Document) -> Option<Self> {
        let schedule = doc.root.child(tag::SCHEDULE)?;
        let scope = schedule.child(tag::SCOPE);

        let programmes = schedule
            .children(tag::PROGRAMME)
            .map(|p| {
                let md = media_descriptions(doc, p);
                Programme {
                    id: string(doc, p.attr(0x80)),
                    short_id: p.attr(0x81).and_then(uint),
                    version: uint16(p.attr(0x82)),
                    names: names(p),
                    short_description: md.short_description,
                    long_description: md.long_description,
                    multimedia: md.multimedia,
                    locations: p
                        .children(tag::LOCATION)
                        .map(|l| {
                            let time = l.child(tag::TIME);
                            ProgrammeLocation {
                                time: time
                                    .and_then(|t| t.attr(0x80))
                                    .and_then(SpiTime::from_bytes),
                                duration: uint16(time.and_then(|t| t.attr(0x81))),
                                bearers: bearers(doc, l, tag::LOCATION_BEARER),
                            }
                        })
                        .collect(),
                    genres: genres(p),
                }
            })
            .collect();

        Some(Self {
            version: uint16(schedule.attr(0x80)),
            creation_time: schedule.attr(0x81).and_then(SpiTime::from_bytes),
            default_language: doc.default_language.clone(),
            scope_start: scope
                .and_then(|s| s.attr(0x80))
                .and_then(SpiTime::from_bytes),
            scope_end: scope
                .and_then(|s| s.attr(0x81))
                .and_then(SpiTime::from_bytes),
            scope_services: scope
                .map(|s| {
                    s.children(tag::SERVICE_SCOPE)
                        .filter_map(|ss| ss.attr(0x80))
                        .filter_map(Bearer::from_dab_bytes)
                        .collect()
                })
                .unwrap_or_default(),
            programmes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn decodes_short_form_timepoint() {
        // TS 102 371 annex C.2: 2003-12-18T17:00:00Z
        let t = SpiTime::from_bytes(&hex("33 BF C4 40")).unwrap();
        assert_eq!(t.utc, 1071766800);
        assert_eq!(t.lto_minutes, None);
    }

    #[test]
    fn decodes_long_form_timepoint_with_lto() {
        // creationTime from a live SI object: 2026-10-01T05:43:09Z (long form, no LTO)
        let t = SpiTime::from_bytes(&hex("3b e0 89 6b 24 00")).unwrap();
        assert_eq!(t.utc, 1790833389);
        assert_eq!(t.lto_minutes, None);

        // same with LTO flag and LTO +2h (4 half-hours)
        let t = SpiTime::from_bytes(&hex("3b e0 99 6b 24 00 04")).unwrap();
        assert_eq!(t.lto_minutes, Some(120));
    }

    #[test]
    fn decodes_dab_bearers() {
        // annex C.1: dab:ce1.c185.c479.0
        assert_eq!(
            Bearer::from_dab_bytes(&hex("40 E1 C1 85 C4 79")),
            Some(Bearer::Dab {
                ecc: 0xE1,
                eid: 0xC185,
                sid: 0xC479,
                scids: 0
            })
        );
        assert_eq!(
            Bearer::from_dab_bytes(&hex("40 E1 C1 85 C4 79"))
                .unwrap()
                .to_string(),
            "dab:ce1.c185.c479.0"
        );
        // 32-bit SId: country id taken from b23..b20
        assert_eq!(
            Bearer::from_dab_bytes(&hex("50 E1 44 01 E1 41 00 01"))
                .unwrap()
                .to_string(),
            "dab:4e1.4401.e1410001.0"
        );
        // 32-bit SId
        assert_eq!(
            Bearer::from_dab_bytes(&hex("50 E1 44 01 44 01 00 01")),
            Some(Bearer::Dab {
                ecc: 0xE1,
                eid: 0x4401,
                sid: 0x4401_0001,
                scids: 0
            })
        );
    }

    #[test]
    fn decodes_annex_c1_service_information() {
        // TS 102 371 table C.1 (with the logo type values of table F.1)
        let data = hex("03 9E 26 9C 80 03 E1 C1 85
             10 0A 01 08 4C 6F 6E 64 6F 6E 20 31
             11 0A 01 08 4C 6F 6E 64 6F 6E 20 31
             28 7D
               10 09 01 07 43 61 70 69 74 61 6C
               11 0C 01 0A 43 61 70 69 74 61 6C 20 46 4D
               13 0B 2B 09 82 04 34 37 39 53 83 01 04
               13 0B 2B 09 82 04 34 37 39 52 83 01 06
               13 1E 2B 1C 82 04 34 37 39 41 83 01 02 80 09 69 6D 61 67 65 2F 70 6E 67
                     85 02 00 80 84 02 00 80
               13 1E 2B 1C 82 04 34 37 39 4C 83 01 02 80 09 69 6D 61 67 65 2F 70 6E 67
                     85 02 00 F0 84 02 01 40
               29 08 80 06 40 E1 C1 85 C4 79");
        let doc = Document::decode(&data).unwrap();
        let si = ServiceInformation::from_document(&doc);

        let ensemble = si.ensemble.unwrap();
        assert_eq!((ensemble.ecc, ensemble.eid), (Some(0xE1), Some(0xC185)));
        assert_eq!(ensemble.names.medium_name.as_deref(), Some("London 1"));

        let svc = &si.services[0];
        assert_eq!(svc.names.short_name.as_deref(), Some("Capital"));
        assert_eq!(svc.names.medium_name.as_deref(), Some("Capital FM"));
        assert_eq!(svc.multimedia.len(), 4);
        assert_eq!(svc.multimedia[0].url.as_deref(), Some("479S"));
        assert_eq!(
            svc.multimedia[0].kind,
            Some(MultimediaKind::LogoColourSquare)
        );
        assert_eq!(svc.multimedia[3].mimetype.as_deref(), Some("image/png"));
        assert_eq!(
            (svc.multimedia[3].width, svc.multimedia[3].height),
            (Some(320), Some(240))
        );
        assert_eq!(
            svc.bearers,
            vec![Bearer::Dab {
                ecc: 0xE1,
                eid: 0xC185,
                sid: 0xC479,
                scids: 0
            }]
        );
    }

    #[test]
    fn decodes_annex_c2_programme_information() {
        let data = hex("02 35 21 33
               24 16 80 04 33 BF C4 40 81 04 33 BF C4 80 25 08 80 06 40 E1 CE 15 C2 24
               1C 19 81 03 FA E4 51
                 11 04 01 02 50 4D
                 19 0C 2C 0A 80 04 33 BF C4 40 81 02 0E 10");
        let doc = Document::decode(&data).unwrap();
        let pi = ProgrammeInformation::from_document(&doc).unwrap();

        assert_eq!(pi.scope_start.unwrap().utc, 1071766800);
        assert_eq!(pi.scope_end.unwrap().utc, 1071766800 + 3600);
        assert_eq!(
            pi.scope_services,
            vec![Bearer::Dab {
                ecc: 0xE1,
                eid: 0xCE15,
                sid: 0xC224,
                scids: 0
            }]
        );

        let p = &pi.programmes[0];
        assert_eq!(p.short_id, Some(16442449));
        assert_eq!(p.names.medium_name.as_deref(), Some("PM"));
        assert_eq!(p.locations[0].time.unwrap().utc, 1071766800);
        assert_eq!(p.locations[0].duration, Some(3600));
    }
}
