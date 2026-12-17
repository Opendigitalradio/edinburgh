use crate::dab::utils::decode_chars;
use crate::utils;
use serde::Serialize;
use thiserror::Error;

use super::ews::{EwsPhase, EwsStage, LocationCode};
use super::fic_stats::CarriedFig;
use super::following::{Bearer, Frequency, LinkedService};
use super::tables;

#[derive(Debug, Serialize)]
pub struct Subchannel {
    pub id: u8,
    pub start: usize,
    pub size: Option<usize>,
    pub pl: Option<String>,
    pub bitrate: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct Fig0 {
    cn: bool,
    oe: bool,
    pd: bool,
    ext: u8,
}

impl Fig0 {
    /// C/N flag of MCI FIGs: the FIG describes the next configuration, not the current one
    pub fn next_config(&self) -> bool {
        self.cn
    }
}

#[derive(Debug, Serialize)]
pub struct Fig1 {
    charset: u8,
    oe: bool,
    ext: u8,
}

// FIG 0s
#[derive(Debug, Serialize)]
pub struct Fig0_0 {
    base: Fig0,
    pub eid: u16,
    /// change flags: 0 = no change, 3 = complete next MCI signalled,
    /// 1 / 2 = next sub-channel / service organization only (legacy)
    pub change_flags: u8,
    pub al_flag: bool,
    /// CIF count (modulo 5 000) of the CIF the FIG is carried in
    pub cif_count: u16,
    /// lower part of the CIF count from which the next configuration applies
    pub occurrence_change: Option<u8>,
}
impl Fig0_0 {
    // FIG 0/0 - Ensemble information (MCI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 4 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        // 16-bit Ensemble ID (Big-Endian)
        let eid = u16::from_be_bytes([data[0], data[1]]);

        let change_flags = data[2] >> 6;

        // alarm flag (bit 5 of data[2])
        let al_flag = (data[2] & 0x20) != 0;

        // CIF count: modulo-20 higher part, modulo-250 lower part
        let cif_count = (data[2] & 0x1F) as u16 * 250 + data[3] as u16;

        // occurrence change is only present when a reconfiguration is signalled
        let occurrence_change = match change_flags {
            0 => None,
            _ => Some(*data.get(4).ok_or(FigError::InvalidSize { l: data.len() })?),
        };

        // log::debug!("FIG0/0: EID: 0x{:04X}, AL: {}", eid, al_flag);

        Ok(Self {
            base,
            eid,
            change_flags,
            al_flag,
            cif_count,
            occurrence_change,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_1 {
    pub base: Fig0,
    pub subchannels: Vec<Subchannel>,
}

impl Fig0_1 {
    // FIG 0/1 - Sub-channel organization (MCI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        let mut offset = 0;
        let mut subchannels = Vec::new();

        while offset < data.len() {
            if offset + 2 > data.len() {
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let id = data[offset] >> 2;
            let start = ((data[offset] & 0x03) as usize) << 8 | data[offset + 1] as usize;
            offset += 2;

            let mut size = None;
            let mut pl = None;
            let mut bitrate = None;

            let short_long_form = data.get(offset).map(|&b| b & 0x80 != 0).unwrap_or(false);

            if short_long_form {
                // long form
                if offset + 1 >= data.len() {
                    return Err(FigError::InvalidSize { l: data.len() });
                }

                let option = (data[offset] & 0x70) >> 4;
                let pl_index = (data[offset] & 0x0C) >> 2;
                let subch_size = ((data[offset] & 0x03) as usize) << 8 | data[offset + 1] as usize;
                offset += 2;

                match option {
                    0b000 => {
                        size = Some(subch_size);
                        pl = Some(format!("EEP {}-A", pl_index + 1));
                        bitrate = Some(subch_size / EEP_A_SIZE_FACTORS[pl_index as usize] * 8);
                    }
                    0b001 => {
                        size = Some(subch_size);
                        pl = Some(format!("EEP {}-B", pl_index + 1));
                        bitrate = Some(subch_size / EEP_B_SIZE_FACTORS[pl_index as usize] * 32);
                    }
                    _ => {}
                }
            } else {
                // short form
                let table_switch = data.get(offset).map(|&b| b & 0x40 != 0).unwrap_or(false);
                if !table_switch {
                    let table_index = (data[offset] & 0x3F) as usize;
                    if table_index < UEP_SIZES.len() {
                        size = Some(UEP_SIZES[table_index]);
                        pl = Some(format!("UEP {}", UEP_PLS[table_index]));
                        bitrate = Some(UEP_BITRATES[table_index]);
                    }
                }
                offset += 1;
            }

            subchannels.push(Subchannel {
                id,
                start,
                size,
                pl,
                bitrate,
            });
        }

        Ok(Self { base, subchannels })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_2 {
    pub base: Fig0,
    pub services: Vec<ServiceComponent>,
}

#[derive(Debug, Serialize)]
pub struct ServiceComponent {
    pub sid: u32,
    pub tmid: u8,
    // ASCTy (TMId 0) or DSCTy (TMId 1)
    pub ty: Option<u8>,
    // SubChId - stream mode only
    pub subchid: Option<u8>,
    // SCId - packet mode only
    pub packet_scid: Option<u16>,
    pub primary: bool,
    pub ca: bool,
}

impl Fig0_2 {
    // FIG 0/2 - Service organization (MCI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        let mut offset = 0;
        let mut services = Vec::new();

        // P/D flag: 16-bit SId (programme) or 32-bit SId (data)
        let sid_len = if base.pd { 4 } else { 2 };

        while offset + sid_len <= data.len() {
            let sid = read_sid(&data[offset..], sid_len);
            offset += sid_len;

            // check remaining bytes
            if offset >= data.len() {
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let num_components = data[offset] & 0x0F; // Number of service components
            offset += 1;

            for _ in 0..num_components {
                if offset + 1 >= data.len() {
                    return Err(FigError::InvalidSize { l: data.len() });
                }

                let tmid = (data[offset] & 0xC0) >> 6; // transport Mechanism ID
                let primary = (data[offset + 1] & 0x02) != 0; // primary component flag
                let ca = (data[offset + 1] & 0x01) != 0; // conditional Access flag

                let (ty, subchid, packet_scid) = match tmid {
                    // MSC stream mode - audio (ASCTy) / data (DSCTy)
                    0 | 1 => (Some(data[offset] & 0x3F), Some(data[offset + 1] >> 2), None),
                    // MSC packet mode - data: 12-bit SCId
                    3 => (
                        None,
                        None,
                        Some(
                            (((data[offset] & 0x3F) as u16) << 6)
                                | ((data[offset + 1] >> 2) as u16),
                        ),
                    ),
                    _ => (None, None, None),
                };
                offset += 2;

                // ignore CA (Conditional Access) components
                if !ca && tmid != 2 {
                    services.push(ServiceComponent {
                        sid,
                        tmid,
                        ty,
                        subchid,
                        packet_scid,
                        primary,
                        ca,
                    });
                }
            }
        }

        Ok(Self { base, services })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_3 {
    pub base: Fig0,
    pub components: Vec<PacketComponent>,
}

#[derive(Debug, Serialize)]
pub struct PacketComponent {
    pub scid: u16,           // 12 bits
    pub dg_flag: bool,       // 1 bit - true: data groups are NOT used
    pub dscty: u8,           // 6 bits
    pub subchid: u8,         // 6 bits
    pub packet_address: u16, // 10 bits
    pub scca: Option<u16>,   // present if scca_flag
}

impl Fig0_3 {
    // FIG 0/3 - Service component in packet mode (MCI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        let mut components = Vec::new();
        let mut offset = 0;

        while offset + 5 <= data.len() {
            let d = &data[offset..];

            let scid = ((d[0] as u16) << 4) | ((d[1] as u16) >> 4);
            let scca_flag = (d[1] & 0x01) != 0;
            let dg_flag = (d[2] & 0x80) != 0;
            let dscty = d[2] & 0x3F;
            let subchid = (d[3] >> 2) & 0x3F;
            let packet_address = (((d[3] & 0x03) as u16) << 8) | (d[4] as u16);
            offset += 5;

            let scca = if scca_flag {
                if offset + 2 > data.len() {
                    return Err(FigError::InvalidSize { l: data.len() });
                }
                let scca = u16::from_be_bytes([data[offset], data[offset + 1]]);
                offset += 2;
                Some(scca)
            } else {
                None
            };

            components.push(PacketComponent {
                scid,
                dg_flag,
                dscty,
                subchid,
                packet_address,
                scca,
            });
        }

        if components.is_empty() {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        Ok(Self { base, components })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_8 {
    pub base: Fig0,
    pub components: Vec<GlobalComponent>,
}

#[derive(Debug, Serialize)]
pub struct GlobalComponent {
    pub sid: u32,
    pub scids: u8,
    // short form: SubChId (stream mode)
    pub subchid: Option<u8>,
    // long form: SCId (packet mode)
    pub packet_scid: Option<u16>,
}

impl Fig0_8 {
    // FIG 0/8 - Service component global definition (MCI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        let sid_len = if base.pd { 4 } else { 2 };
        let mut components = Vec::new();
        let mut offset = 0;

        while offset + sid_len + 2 <= data.len() {
            let sid = read_sid(&data[offset..], sid_len);
            offset += sid_len;

            let ext_flag = data[offset] & 0x80 != 0;
            let scids = data[offset] & 0x0F;
            offset += 1;

            let long_form = data[offset] & 0x80 != 0;
            let (subchid, packet_scid) = if long_form {
                if offset + 2 > data.len() {
                    return Err(FigError::InvalidSize { l: data.len() });
                }
                let scid = u16::from_be_bytes([data[offset], data[offset + 1]]) & 0x0FFF;
                offset += 2;
                (None, Some(scid))
            } else {
                let subchid = data[offset] & 0x3F;
                offset += 1;
                (Some(subchid), None)
            };

            if ext_flag {
                offset += 1;
            }

            components.push(GlobalComponent {
                sid,
                scids,
                subchid,
                packet_scid,
            });
        }

        Ok(Self { base, components })
    }
}

fn read_sid(data: &[u8], len: usize) -> u32 {
    data[..len]
        .iter()
        .fold(0u32, |acc, &b| (acc << 8) | b as u32)
}

#[derive(Debug, Serialize)]
pub struct Fig0_5 {
    base: Fig0,
    pub services: Vec<ServiceLanguage>,
}

#[derive(Debug, Serialize)]
pub struct ServiceLanguage {
    pub scid: u8,
    pub language: tables::Language,
}

impl Fig0_5 {
    // FIG 0/5 - Service component language (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        // a single entry in short form
        if data.len() < 2 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let mut services = Vec::new();
        let mut offset = 0;

        while offset + 1 < data.len() {
            let byte = data[offset];
            let ls_flag = (byte & 0x80) != 0;

            if ls_flag {
                // long form — skip 3 bytes
                // log::debug!("FIG0/5: Long form detected, skipping 3 bytes");
                offset += 3;
                continue;
            }
            let msc_fic_flag = (byte & 0x40) != 0;
            if !msc_fic_flag {
                let scid = byte & 0x3F;
                let language = data[offset + 1];

                services.push(ServiceLanguage {
                    scid,
                    language: tables::Language::from(language),
                });
            }

            offset += 2;
        }

        // log::debug!("FIG0/5: {:?} - SVC: {:?}", base, services);
        // log::debug!("FIG0/5: SVC: {:?}", services);

        Ok(Self { base, services })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_9 {
    base: Fig0,
    pub lto: i32,
    pub ecc: u8,
    pub int_table_id: u8,
}

impl Fig0_9 {
    // FIG 0/9 - Country, LTO & International table (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 3 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        // log::debug!("FIG0/9: {:?} - SVC: {:?} - {} bytes", base, data, data.len());

        let ext_flag = (data[0] & 0x80) != 0;
        let lto_raw = data[0] & 0x3F;
        let lto_sign = if (lto_raw & 0x20) == 0 { 1 } else { -1 };

        let lto_half_hours = lto_raw & 0x1F;

        let lto = lto_sign * (lto_half_hours as i32) / 2;
        let ecc = data[1];
        let int_table_id = data[2];

        // log::debug!("ECC: {} int_table_id: {}", ecc, int_table_id);

        /*
        Extended field: this n × 8-bit field shall contain one or more sub-fields, which define those services for which their
        ECC differs from that of the ensemble.
        */
        if ext_flag {
            let mut idx = 3;
            while idx + 3 <= data.len() {
                let byte = data[idx];
                let num_services = byte >> 6;
                let _ecc = data
                    .get(idx + 1)
                    .copied()
                    .ok_or(FigError::InvalidSize { l: data.len() })?;

                let mut sids = Vec::new();
                for i in 0..num_services {
                    let sid_offset = idx + 2 + (i as usize) * 2;
                    if sid_offset + 1 >= data.len() {
                        return Err(FigError::InvalidSize { l: data.len() });
                    }
                    let sid = u16::from_be_bytes([data[sid_offset], data[sid_offset + 1]]);
                    sids.push(sid);
                }

                let size = 2 + (num_services as usize) * 2;
                idx += size;

                // log::debug!("FIG0/9: Extended subfield: ecc: {} sids: {:?}", ecc, sids);

                // TODO: we somehow want to store this ;)
            }
        }

        // log::debug!("FIG0/9 ext: {} lto: {} ecc: {} int_table_id: {}", ext_flag, lto, ecc, int_table_id);

        Ok(Self {
            base,
            lto,
            ecc,
            int_table_id,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_10 {
    base: Fig0,
    pub mjd: u32,
    pub lsi: bool,
    pub utc_flag: bool,
    pub utc: DateTimeUTC,
}

#[derive(Debug, Serialize)]
pub enum DateTimeUTC {
    Short {
        year: i32,
        month: u8,
        day: u8,
        hours: u8,
        minutes: u8,
    },
    Long {
        year: i32,
        month: u8,
        day: u8,
        hours: u8,
        minutes: u8,
        seconds: u8,
        milliseconds: u16,
    },
}

impl Fig0_10 {
    // FIG 0/10 - Date & time (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 4 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        // log::debug!("FIG0/10: {:?} - SVC: {:?}", base, data);

        // correct MJD extraction: 17 bits from data[0], data[1], and top 2 bits of data[2]
        let mjd =
            (((data[0] & 0x7F) as u32) << 10) | ((data[1] as u32) << 2) | ((data[2] as u32) >> 6);

        // inline MJD > Gregorian date conversion. consider moving this to a another place..
        let mjd_f = mjd as f64;
        let y0 = ((mjd_f - 15078.2) / 365.25).floor();
        let m0 = ((mjd_f - 14956.1 - (y0 * 365.25).floor()) / 30.6001).floor();
        let d = (mjd_f - 14956.0 - (y0 * 365.25).floor() - (m0 * 30.6001).floor()) as u8;
        let k = if m0 == 14.0 || m0 == 15.0 { 1.0 } else { 0.0 };
        let year = (y0 + k) as i32 + 1900;
        let month = (m0 - 1.0 - k * 12.0) as u8;
        let day = d;

        let lsi = ((data[2] >> 5) & 0x01) != 0;
        let utc_flag = ((data[2] >> 3) & 0x01) != 0;

        let utc = if utc_flag {
            if data.len() < 6 {
                log::warn!(
                    "FIG0/10: Invalid size for long form UTC: {} bytes",
                    data.len()
                );
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let hour = ((data[2] & 0x07) << 2) | (data[3] >> 6);
            let minute = data[3] & 0x3F;
            let second = data[4] >> 2;
            let millisecond = ((data[4] & 0x03) as u16) << 8 | data[5] as u16;

            DateTimeUTC::Long {
                year,
                month,
                day,
                hours: hour,
                minutes: minute,
                seconds: second,
                milliseconds: millisecond,
            }
        } else {
            if data.len() < 6 {
                log::warn!(
                    "FIG0/10: Invalid size for short form UTC: {} bytes",
                    data.len()
                );
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let b4 = data[4];
            let b5 = data[5];

            let hour = (b4 >> 3) & 0x1F;
            let minute = ((b4 & 0x07) << 3) | (b5 >> 5);

            DateTimeUTC::Short {
                year,
                month,
                day,
                hours: hour,
                minutes: minute,
            }
        };

        Ok(Self {
            base,
            mjd,
            lsi,
            utc_flag,
            utc,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_13 {
    pub base: Fig0,
    pub services: Vec<ServiceUA>,
}

#[derive(Debug, Serialize)]
pub struct ServiceUA {
    pub sid: u32,
    pub scids: u8,
    pub uas: Vec<tables::UserApplication>,
}

impl Fig0_13 {
    // FIG 0/13 - User application information (MCI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        let sid_len = if base.pd { 4 } else { 2 };
        let mut services = Vec::new();
        let mut offset = 0;

        while offset + sid_len < data.len() {
            let sid = read_sid(&data[offset..], sid_len);
            offset += sid_len;

            let scids = data[offset] >> 4;
            let num_uas = data[offset] & 0x0F;
            offset += 1;

            if num_uas == 0 {
                break;
            }

            if num_uas > 6 {
                log::warn!("FIG0/13: Invalid number of User Applications: {num_uas}");
                break;
            }

            let mut uas = Vec::new();

            for _ in 0..num_uas {
                if offset + 2 > data.len() {
                    log::warn!("FIG0/13: Unexpected end of buffer before UA entry");
                    break;
                }

                let ua_type = ((data[offset] as u16) << 3) | ((data[offset + 1] >> 5) as u16);
                let ua_data_length = data[offset + 1] & 0x1F;
                offset += 2;

                if offset + ua_data_length as usize > data.len() {
                    log::warn!(
                        "FIG0/13: UA data ({} bytes) exceeds buffer (remaining: {})",
                        ua_data_length,
                        data.len() - offset
                    );
                    break;
                }

                let _ua_data = &data[offset..offset + ua_data_length as usize];
                offset += ua_data_length as usize;

                uas.push(tables::UserApplication::from(ua_type));
            }

            services.push(ServiceUA { sid, scids, uas });
        }

        Ok(Self { base, services })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_17 {
    base: Fig0,
    pub services: Vec<ServicePty>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ServicePty {
    pub sid: u16,
    /// S/D flag: the code follows the items within a programme
    pub dynamic: bool,
    /// international code
    pub code: u8,
}

impl Fig0_17 {
    // FIG 0/17 - Programme type (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 4 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let mut services = Vec::new();

        for &[sid_hi, sid_lo, flags, code] in data.as_chunks().0 {
            // reserved, the layout of the rest of the FIG is undefined if set
            if flags & 0x30 != 0 {
                log::debug!("FIG0/17: reserved flags set: 0x{flags:02X}");
                break;
            }

            services.push(ServicePty {
                sid: u16::from_be_bytes([sid_hi, sid_lo]),
                dynamic: flags & 0x80 != 0,
                // 5 bits, and the bit reserved for extending the code range
                code: code & 0x3F,
            });
        }

        Ok(Self { base, services })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_18 {
    base: Fig0,
    pub services: Vec<ServiceAnnouncements>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ServiceAnnouncements {
    pub sid: u16,
    /// ASu flags: types of announcements that may interrupt the service
    pub flags: u16,
    pub clusters: Vec<u8>,
}

impl Fig0_18 {
    // FIG 0/18 - Announcement support (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 5 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let mut services = Vec::new();
        let mut rest = data;

        while let Some((&[s0, s1, f0, f1, n], tail)) = rest.split_first_chunk() {
            let Some((clusters, tail)) = tail.split_at_checked((n & 0x07) as usize) else {
                log::warn!("FIG0/18: clusters exceed the FIG");
                break;
            };
            services.push(ServiceAnnouncements {
                sid: u16::from_be_bytes([s0, s1]),
                flags: u16::from_be_bytes([f0, f1]),
                clusters: clusters.to_vec(),
            });
            rest = tail;
        }

        Ok(Self { base, services })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_19 {
    base: Fig0,
    pub announcements: Vec<AnnouncementSwitching>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct AnnouncementSwitching {
    pub cluster: u8,
    /// ASw flags: type of the announcement, 0 at its end
    pub flags: u16,
    pub subchid: u8,
}

impl Fig0_19 {
    // FIG 0/19 - Announcement switching (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 4 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let announcements = data
            .as_chunks()
            .0
            .iter()
            .map(|&[cluster, f0, f1, sub]| AnnouncementSwitching {
                cluster,
                flags: u16::from_be_bytes([f0, f1]),
                // the new flag (0x80) is to be ignored (TS 103 176, 7.3.10)
                subchid: sub & 0x3F,
            })
            .collect();

        Ok(Self {
            base,
            announcements,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_6 {
    base: Fig0,
    pub links: Vec<ServiceLink>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ServiceLink {
    pub lsn: u16,
    pub active: bool,
    pub hard: bool,
    pub international: bool,
    /// None: short form
    pub services: Option<Vec<LinkedService>>,
    /// hard link to no service at all, overrides the implicit one to FM
    pub dead: bool,
}

impl Fig0_6 {
    // FIG 0/6 - Service linking (SI)
    pub fn from_bytes(base: Fig0, mut data: &[u8]) -> Result<Self, FigError> {
        let invalid = FigError::InvalidSize { l: data.len() };
        let mut links = Vec::new();

        while let [b0, b1, rest @ ..] = data {
            let international = b0 & 0x10 != 0;
            let mut link = ServiceLink {
                lsn: u16::from_be_bytes([b0 & 0x0F, *b1]),
                active: b0 & 0x40 != 0,
                hard: b0 & 0x20 != 0,
                international,
                services: None,
                dead: false,
            };
            data = rest;

            if b0 & 0x80 != 0 {
                let [header, rest @ ..] = rest else {
                    return Err(invalid);
                };
                let qualifier = header >> 5 & 0b11;
                let count = usize::from(header & 0x0F);
                let id_len = match (base.pd, international) {
                    (true, _) => 4,
                    (false, true) => 3,
                    (false, false) => 2,
                };
                let Some((ids, rest)) = rest.split_at_checked(count * id_len) else {
                    return Err(invalid);
                };
                data = rest;

                let services = ids.chunks_exact(id_len).enumerate().map(|(i, id)| {
                    // the key service is always the first one of the start
                    let bearer = match qualifier {
                        _ if i == 0 && !base.cn => Bearer::Dab,
                        0b00 => Bearer::Dab,
                        0b01 => Bearer::FmRds,
                        _ => Bearer::DrmOrAmss,
                    };
                    // ECC first, or a part of the id
                    let (ecc, id) = match id {
                        [ecc, hi, lo] if bearer != Bearer::DrmOrAmss => {
                            (Some(*ecc), &[*hi, *lo][..])
                        }
                        id => (None, id),
                    };
                    LinkedService {
                        bearer,
                        id: id.iter().fold(0, |acc, b| acc << 8 | u32::from(*b)),
                        ecc,
                        low_preference: header & 0x10 != 0,
                    }
                });
                // a qualifier that is reserved
                let services: Vec<_> = match qualifier {
                    0b10 => services.take(usize::from(!base.cn)).collect(),
                    _ => services.collect(),
                };
                link.dead = link.hard && !base.cn && qualifier == 0b01 && services.len() == 1;
                link.services = Some(services);
            }

            links.push(link);
        }

        Ok(Self { base, links })
    }

    /// C/N flag: start of an entry or announcement of its change, otherwise its continuation or
    /// activation state
    pub fn is_start(&self) -> bool {
        !self.base.cn
    }

    pub fn is_data(&self) -> bool {
        self.base.pd
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_21 {
    base: Fig0,
    pub entries: Vec<FrequencyEntry>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct FrequencyEntry {
    pub bearer: Bearer,
    pub id: u32,
    pub rfa: u16,
    /// None: the entry is going to change
    pub frequencies: Option<Vec<Frequency>>,
}

impl Fig0_21 {
    // FIG 0/21 - Frequency information (SI)
    pub fn from_bytes(base: Fig0, mut data: &[u8]) -> Result<Self, FigError> {
        let invalid = FigError::InvalidSize { l: data.len() };
        let mut entries = Vec::new();

        while let [b0, b1, rest @ ..] = data {
            let header = u16::from_be_bytes([*b0, *b1]);
            let Some((mut list, rest)) = rest.split_at_checked(usize::from(header & 0x1F)) else {
                return Err(invalid);
            };
            data = rest;

            while let [hi, lo, b, rest @ ..] = list {
                let Some((freqs, rest)) = rest.split_at_checked(usize::from(b & 0b111)) else {
                    return Err(invalid);
                };
                list = rest;

                let mut id = u32::from(u16::from_be_bytes([*hi, *lo]));
                let continuity = b & 0x08 != 0;
                let (bearer, frequencies) = match b >> 4 {
                    0b0000 => (Bearer::Dab, dab_frequencies(freqs, continuity)),
                    0b1000 => (Bearer::FmRds, fm_frequencies(freqs, continuity)),
                    range @ (0b0110 | 0b1110) => {
                        let (msb, freqs) = freqs.split_first().unwrap_or((&0, &[]));
                        id |= u32::from(*msb) << 16;
                        match range {
                            0b0110 => (Bearer::Drm, am_frequencies(freqs, continuity, 10)),
                            _ => (Bearer::Amss, am_frequencies(freqs, continuity, 1)),
                        }
                    }
                    // reserved
                    _ => continue,
                };

                entries.push(FrequencyEntry {
                    bearer,
                    id,
                    rfa: header >> 5,
                    frequencies: (b & 0b111 != 0).then_some(frequencies),
                });
            }
        }

        Ok(Self { base, entries })
    }

    /// C/N flag, as for FIG 0/6
    pub fn is_start(&self) -> bool {
        !self.base.cn
    }

    pub fn is_other(&self) -> bool {
        self.base.oe
    }
}

fn dab_frequencies(data: &[u8], continuity: bool) -> Vec<Frequency> {
    data.as_chunks()
        .0
        .iter()
        .map(|&[b0, b1, b2]| (b0 >> 3, u32::from_be_bytes([0, b0 & 0b111, b1, b2])))
        // other values of the control field are reserved
        .filter(|(control, freq)| *control <= 0b11 && *freq != 0)
        .map(|(control, freq)| Frequency {
            khz: freq * 16,
            adjacent: Some(control & 1 == 0),
            continuity,
        })
        .collect()
}

fn fm_frequencies(data: &[u8], continuity: bool) -> Vec<Frequency> {
    data.iter()
        .filter(|freq| (1..=204).contains(*freq))
        .map(|freq| Frequency {
            khz: 87_500 + u32::from(*freq) * 100,
            adjacent: None,
            continuity,
        })
        .collect()
}

// `multiplier`: applies if the first bit is set
fn am_frequencies(data: &[u8], continuity: bool, multiplier: u32) -> Vec<Frequency> {
    data.as_chunks()
        .0
        .iter()
        .map(|b| u16::from_be_bytes(*b))
        .filter(|freq| freq & 0x7FFF != 0)
        .map(|freq| Frequency {
            khz: u32::from(freq & 0x7FFF) * if freq & 0x8000 != 0 { multiplier } else { 1 },
            adjacent: None,
            continuity,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct Fig0_24 {
    base: Fig0,
    pub services: Vec<OtherEnsembles>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct OtherEnsembles {
    pub sid: u32,
    /// none: the entry is going to change
    pub eids: Vec<u16>,
}

impl Fig0_24 {
    // FIG 0/24 - Other ensembles with a service (SI)
    pub fn from_bytes(base: Fig0, mut data: &[u8]) -> Result<Self, FigError> {
        let invalid = FigError::InvalidSize { l: data.len() };
        let sid_len = if base.pd { 4 } else { 2 };
        let mut services = Vec::new();

        while data.len() > sid_len {
            let sid = read_sid(data, sid_len);
            let count = usize::from(data[sid_len] & 0x0F);
            let Some((eids, rest)) = data[sid_len + 1..].split_at_checked(count * 2) else {
                return Err(invalid);
            };
            data = rest;

            let eids = eids.as_chunks().0;
            services.push(OtherEnsembles {
                sid,
                eids: eids.iter().map(|b| u16::from_be_bytes(*b)).collect(),
            });
        }

        Ok(Self { base, services })
    }

    /// C/N flag, as for FIG 0/6
    pub fn is_start(&self) -> bool {
        !self.base.cn
    }

    pub fn is_data(&self) -> bool {
        self.base.pd
    }

    pub fn is_other(&self) -> bool {
        self.base.oe
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_15 {
    base: Fig0,
    pub signal: EwsSignal,
}

#[derive(Debug, PartialEq, Serialize)]
pub enum EwsSignal {
    /// the ensemble takes part in EWS, there are no alerts
    Heartbeat,
    /// sustain or end phase of the alert in this ensemble
    Tuned { phase: EwsPhase, subchid: u8 },
    /// trigger or pre-trigger phase
    Alert {
        /// carried in another ensemble
        ensemble_id: Option<u16>,
        subchid: Option<u8>,
        /// pre-trigger phase: when the trigger phase starts
        start_second: Option<u8>,
        stage: EwsStage,
        incident: u8,
        /// location codes, and the number of FIGs following with more. None if invalid.
        area: Option<(Vec<LocationCode>, u8)>,
    },
}

impl Fig0_15 {
    // FIG 0/15 - EWS information (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        let invalid = FigError::InvalidSize { l: data.len() };

        let (ensemble_id, subchid, start_second, rest) = match *data {
            [] => {
                let signal = EwsSignal::Heartbeat;
                return Ok(Self { base, signal });
            }
            [hi, lo, ref rest @ ..] if base.oe => {
                (Some(u16::from_be_bytes([hi, lo])), None, None, rest)
            }
            [id, ref rest @ ..] if !base.oe => {
                let subchid = id & 0x3F;
                match (EwsPhase::from(id >> 6), rest) {
                    (EwsPhase::PreTrigger, [second, rest @ ..]) => {
                        // 63: second 0, with the shortest trigger phase
                        let second = Some(second & 0x3F).filter(|s| *s != 63).unwrap_or(0);
                        (None, Some(subchid), Some(second), rest)
                    }
                    (EwsPhase::PreTrigger, []) => return Err(invalid),
                    (EwsPhase::Trigger, rest) => (None, Some(subchid), None, rest),
                    (phase, _) => {
                        let signal = EwsSignal::Tuned { phase, subchid };
                        return Ok(Self { base, signal });
                    }
                }
            }
            _ => return Err(invalid),
        };
        let [status, codes @ ..] = rest else {
            return Err(invalid);
        };

        let area = LocationCode::parse_all(codes);
        if area.is_none() {
            log::warn!("FIG0/15: invalid location codes: {codes:02X?}");
        }

        Ok(Self {
            base,
            signal: EwsSignal::Alert {
                ensemble_id,
                subchid,
                start_second,
                stage: EwsStage::from(status >> 4),
                incident: status & 0x0F,
                area,
            },
        })
    }

    /// C/N flag: 0 for the first FIG of an alert. In the sustain and end phase: 0 if there are
    /// also alerts in other ensembles.
    pub fn is_first(&self) -> bool {
        !self.base.cn
    }
}

// FIG 1s
#[derive(Debug, Serialize)]
pub struct Fig1_0 {
    base: Fig1,
    pub eid: u16,
    pub label: String,
    pub short_label: String,
}
impl Fig1_0 {
    pub fn from_bytes(base: Fig1, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 20 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let eid = u16::from_be_bytes([data[0], data[1]]);
        let label = decode_chars(&data[2..18], base.charset)
            .trim_end()
            .to_string();
        let short_label =
            Self::derive_short_label(&label, u16::from_be_bytes([data[18], data[19]]));

        Ok(Self {
            base,
            eid,
            label,
            short_label,
        })
    }

    fn derive_short_label(label: &str, mask: u16) -> String {
        let mut short = String::new();

        for (i, ch) in label.chars().enumerate() {
            if mask & (0x8000 >> i) != 0 {
                short.push(ch);
            }
        }

        short
    }
}

#[derive(Debug, Serialize)]
pub struct Fig1_1 {
    base: Fig1,
    pub sid: u16,
    pub label: String,
    pub short_label: String,
}

impl Fig1_1 {
    pub fn from_bytes(base: Fig1, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 20 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let sid = u16::from_be_bytes([data[0], data[1]]);
        let label = decode_chars(&data[2..18], base.charset)
            .trim_end()
            .to_string();
        let short_label =
            Self::derive_short_label(&label, u16::from_be_bytes([data[18], data[19]]));

        Ok(Self {
            base,
            sid,
            label,
            short_label,
        })
    }

    fn derive_short_label(label: &str, mask: u16) -> String {
        let mut short = String::new();

        for (i, ch) in label.chars().enumerate() {
            if mask & (0x8000 >> i) != 0 {
                short.push(ch);
            }
        }

        short
    }
}

#[derive(Debug, Serialize)]
pub struct Fig1_5 {
    base: Fig1,
    pub sid: u32,
    pub label: String,
    pub short_label: String,
}

impl Fig1_5 {
    // FIG 1/5 - Data service label (32-bit SId)
    pub fn from_bytes(base: Fig1, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 22 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let sid = read_sid(data, 4);
        let label = decode_chars(&data[4..20], base.charset)
            .trim_end()
            .to_string();
        let short_label =
            Fig1_1::derive_short_label(&label, u16::from_be_bytes([data[20], data[21]]));

        Ok(Self {
            base,
            sid,
            label,
            short_label,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig1_4 {
    base: Fig1,
}
impl Fig1_4 {
    pub fn from_bytes(base: Fig1, _data: &[u8]) -> Result<Self, FigError> {
        // implement decoding here

        Ok(Self { base })
    }
}

#[derive(Debug, Serialize)]
pub enum Fig {
    F0_0(Fig0_0),
    F0_1(Fig0_1),
    F0_2(Fig0_2),
    F0_3(Fig0_3),
    F0_5(Fig0_5),
    F0_8(Fig0_8),
    F0_9(Fig0_9),
    F0_10(Fig0_10),
    F0_13(Fig0_13),
    F0_6(Fig0_6),
    F0_15(Fig0_15),
    F0_21(Fig0_21),
    F0_24(Fig0_24),
    F0_17(Fig0_17),
    F0_18(Fig0_18),
    F0_19(Fig0_19),
    //
    F1_0(Fig1_0),
    F1_1(Fig1_1),
    F1_4(Fig1_4),
    F1_5(Fig1_5),
}

#[derive(Debug, Error)]
pub enum FigError {
    #[error("Unsupported FIG: {kind}")]
    Unsupported { kind: u8 },

    #[error("Missing FIG data")]
    InvalidSize { l: usize },

    #[error("Missing FIG data")]
    NoData,
}

#[derive(Debug, Error)]
pub enum FicError {
    #[error("Invalid FIC size: {l}")]
    SizeInvalid { l: usize },

    #[error("FIB CRC mismatch")]
    FibCrcMismatch,

    #[error("FIG error: {0}")]
    FigError(#[from] FigError), // converts FigError to FicError
}

/// Content of the FIC of one frame
#[derive(Debug, Default)]
pub struct Fic {
    pub figs: Vec<Fig>,
    /// all FIGs, also those that are not decoded
    pub carried: Vec<CarriedFig>,
    /// number of FIBs, including those with errors
    pub fibs: usize,
    /// FIBs discarded because of a CRC mismatch
    pub fib_errors: usize,
}

#[derive(Debug)]
pub struct FicDecoder {
    #[allow(dead_code)]
    eid: Option<String>,
}

impl FicDecoder {
    pub fn from_bytes(data: &[u8]) -> Result<Fic, FicError> {
        if !data.len().is_multiple_of(32) {
            return Err(FicError::SizeInvalid { l: data.len() });
        }

        let mut fic = Fic::default();

        for chunk in data.chunks(32) {
            fic.fibs += 1;
            match Self::decode_fib(chunk) {
                Ok(fib) => {
                    fic.figs.extend(fib.figs);
                    fic.carried.extend(fib.carried);
                }
                Err(FicError::FibCrcMismatch) => {
                    log::warn!("FicDecoder: Discarding FIB due to CRC mismatch");
                    fic.fib_errors += 1;
                }
                Err(e) => return Err(e),
            }
        }

        Ok(fic)
    }

    // the number of FIBs is left to the caller
    fn decode_fib(data: &[u8]) -> Result<Fic, FicError> {
        let crc_stored = u16::from_be_bytes([data[30], data[31]]);
        let crc_calculated = utils::calc_crc16_ccitt(&data[..30]);

        if crc_stored != crc_calculated {
            return Err(FicError::FibCrcMismatch);
        }

        let mut fib = Fic::default();

        let mut offset = 0;

        while offset < 30 && data[offset] != 0xFF {
            let fig_type = data[offset] >> 5;
            let fig_length = (data[offset] & 0x1F) as usize;

            offset += 1;

            // FIGs do not continue in the next FIB
            if offset + fig_length > 30 {
                log::warn!("FicDecoder: Discarding FIG exceeding the FIB");
                break;
            }

            let fig_data = &data[offset..offset + fig_length];

            // primary type: 0 / 1
            let fig = match fig_type {
                0 => Self::decode_fig0(fig_data).ok(),
                1 => Self::decode_fig1(fig_data).ok(),
                _ => {
                    log::warn!("Unknown FIG type: {}", fig_type);
                    None
                }
            };

            fib.carried
                .push(CarriedFig::new(fig_type, fig_data, fig.as_ref()));
            fib.figs.extend(fig);

            offset += fig_length;
        }

        // log::debug!("FicDecoder: {} figs", fib.figs.len());

        Ok(fib)
    }

    pub(super) fn decode_fig0(data: &[u8]) -> Result<Fig, FigError> {
        if data.is_empty() {
            return Err(FigError::NoData);
        }

        let header = data[0];

        let cn = header & 0x80 != 0; // Bit 7
        let oe = header & 0x40 != 0; // Bit 6
        let pd = header & 0x20 != 0; // Bit 5
        let ext = header & 0x1F; // Bits 0-4

        // log::debug!("FIG0: cn: {}, oe: {}, pd: {}, ext: {}", cn, oe, pd, ext);

        let base = Fig0 { cn, oe, pd, ext };

        match ext {
            0 => Ok(Fig::F0_0(Fig0_0::from_bytes(base, &data[1..])?)),
            1 => Ok(Fig::F0_1(Fig0_1::from_bytes(base, &data[1..])?)),
            2 => Ok(Fig::F0_2(Fig0_2::from_bytes(base, &data[1..])?)),
            3 => Ok(Fig::F0_3(Fig0_3::from_bytes(base, &data[1..])?)),
            5 => Ok(Fig::F0_5(Fig0_5::from_bytes(base, &data[1..])?)),
            6 => Ok(Fig::F0_6(Fig0_6::from_bytes(base, &data[1..])?)),
            8 => Ok(Fig::F0_8(Fig0_8::from_bytes(base, &data[1..])?)),
            9 => Ok(Fig::F0_9(Fig0_9::from_bytes(base, &data[1..])?)),
            10 => Ok(Fig::F0_10(Fig0_10::from_bytes(base, &data[1..])?)),
            13 => Ok(Fig::F0_13(Fig0_13::from_bytes(base, &data[1..])?)),
            15 => Ok(Fig::F0_15(Fig0_15::from_bytes(base, &data[1..])?)),
            17 => Ok(Fig::F0_17(Fig0_17::from_bytes(base, &data[1..])?)),
            18 => Ok(Fig::F0_18(Fig0_18::from_bytes(base, &data[1..])?)),
            19 => Ok(Fig::F0_19(Fig0_19::from_bytes(base, &data[1..])?)),
            21 => Ok(Fig::F0_21(Fig0_21::from_bytes(base, &data[1..])?)),
            24 => Ok(Fig::F0_24(Fig0_24::from_bytes(base, &data[1..])?)),
            _ => Err(FigError::Unsupported { kind: ext }),
        }
    }

    fn decode_fig1(data: &[u8]) -> Result<Fig, FigError> {
        if data.is_empty() {
            return Err(FigError::NoData);
        }

        let header = data[0];

        let charset = header >> 4; // Upper 4 bits
        let oe = (header & 0x08) != 0; // Bit 3 (boolean)
        let ext = header & 0x07; // Lower 3 bits

        // log::debug!("FIG1: charset: {}, oe: {}, ext: {}", charset, oe, ext);

        let base = Fig1 { charset, oe, ext };

        match ext {
            0 => Ok(Fig::F1_0(Fig1_0::from_bytes(base, &data[1..])?)),
            1 => Ok(Fig::F1_1(Fig1_1::from_bytes(base, &data[1..])?)),
            4 => Ok(Fig::F1_4(Fig1_4::from_bytes(base, &data[1..])?)),
            5 => Ok(Fig::F1_5(Fig1_5::from_bytes(base, &data[1..])?)),
            _ => Err(FigError::Unsupported { kind: ext }),
        }
    }
}

const UEP_SIZES: [usize; 64] = [
    16, 21, 24, 29, 35, 24, 29, 35, 42, 52, 29, 35, 42, 52, 32, 42, 48, 58, 70, 40, 52, 58, 70, 84,
    48, 58, 70, 84, 104, 58, 70, 84, 104, 64, 84, 96, 116, 140, 80, 104, 116, 140, 168, 96, 116,
    140, 168, 208, 116, 140, 168, 208, 232, 128, 168, 192, 232, 280, 160, 208, 280, 192, 280, 416,
];

const UEP_PLS: [u8; 64] = [
    5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3,
    2, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 2, 5, 3, 1,
];

const UEP_BITRATES: [usize; 64] = [
    32, 32, 32, 32, 32, 48, 48, 48, 48, 48, 56, 56, 56, 56, 64, 64, 64, 64, 64, 80, 80, 80, 80, 80,
    96, 96, 96, 96, 96, 112, 112, 112, 112, 128, 128, 128, 128, 128, 160, 160, 160, 160, 160, 192,
    192, 192, 192, 192, 224, 224, 224, 224, 224, 256, 256, 256, 256, 256, 320, 320, 320, 384, 384,
    384,
];

const EEP_A_SIZE_FACTORS: [usize; 4] = [12, 8, 6, 4];
const EEP_B_SIZE_FACTORS: [usize; 4] = [27, 21, 18, 15];

#[cfg(test)]
mod tests {
    use super::*;

    // FIG bodies (FIG type 0/1 header byte included) captured from a live ODR-DabMux ensemble
    // carrying an SPI service in packet mode.
    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn parses_fig0_5_with_a_single_language() {
        let Fig::F0_5(fig) = FicDecoder::decode_fig0(&hex("05010f")).unwrap() else {
            panic!("expected FIG 0/5");
        };
        assert_eq!(fig.services.len(), 1);
        assert_eq!(fig.services[0].scid, 1);
        assert_eq!(fig.services[0].language, tables::Language::from(0x0F));
    }

    #[test]
    fn parses_fig0_0_reconfiguration_announcement() {
        // EId 0x4FFF, change flags 11, CIF count 3 * 250 + 200, occurrence change 180
        let Fig::F0_0(fig) = FicDecoder::decode_fig0(&hex("004fffc3c8b4")).unwrap() else {
            panic!("expected FIG 0/0");
        };
        assert_eq!(fig.eid, 0x4FFF);
        assert_eq!(fig.change_flags, 3);
        assert!(!fig.al_flag);
        assert_eq!(fig.cif_count, 950);
        assert_eq!(fig.occurrence_change, Some(180));

        // no change: occurrence change field absent
        let Fig::F0_0(fig) = FicDecoder::decode_fig0(&hex("004fff23c8")).unwrap() else {
            panic!("expected FIG 0/0");
        };
        assert_eq!(fig.change_flags, 0);
        assert!(fig.al_flag);
        assert_eq!(fig.occurrence_change, None);
    }

    #[test]
    fn discards_fib_with_crc_error() {
        let mut fib = vec![0xFF; 32];
        fib[..6].copy_from_slice(&hex("05004fff0300"));
        let crc = utils::calc_crc16_ccitt(&fib[..30]);
        fib[30..].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(FicDecoder::decode_fib(&fib).unwrap().figs.len(), 1);

        fib[3] ^= 0x01;
        assert!(matches!(
            FicDecoder::decode_fib(&fib),
            Err(FicError::FibCrcMismatch)
        ));
    }

    #[test]
    fn counts_fibs_with_crc_errors() {
        let mut good = vec![0xFF; 32];
        good[..6].copy_from_slice(&hex("05004fff0300"));
        let crc = utils::calc_crc16_ccitt(&good[..30]);
        good[30..].copy_from_slice(&crc.to_be_bytes());
        let mut bad = good.clone();
        bad[3] ^= 0x01;

        // the FIBs around the one with the error are still decoded
        let fic = FicDecoder::from_bytes(&[good.clone(), bad, good].concat()).unwrap();
        assert_eq!((fic.fibs, fic.fib_errors, fic.figs.len()), (3, 1, 2));
    }

    #[test]
    fn parses_fig0_17_programme_types() {
        let pty = |sid, dynamic, code| ServicePty { sid, dynamic, code };

        // captured: dynamic (Swiss ensemble) and static (German ensemble)
        let Fig::F0_17(fig) = FicDecoder::decode_fig0(&hex("114f2c800f4de68009")).unwrap() else {
            panic!("expected FIG 0/17");
        };
        assert_eq!(
            fig.services,
            vec![pty(0x4F2C, true, 15), pty(0x4DE6, true, 9)]
        );
        let Fig::F0_17(fig) = FicDecoder::decode_fig0(&hex("11dd1b000a1711001b")).unwrap() else {
            panic!("expected FIG 0/17");
        };
        assert_eq!(
            fig.services,
            vec![pty(0xDD1B, false, 10), pty(0x1711, false, 27)]
        );

        // truncated
        assert!(FicDecoder::decode_fig0(&hex("114f2c80")).is_err());
    }

    #[test]
    fn ignores_fig_exceeding_the_fib() {
        // FIG 0/0, then a FIG 1 header announcing 31 bytes at the end of the FIB
        let mut fib = vec![0xFF; 32];
        fib[..6].copy_from_slice(&hex("05004fff0300"));
        fib[6..29].copy_from_slice(&[[0x16].as_slice(), &[0; 22]].concat());
        fib[29] = 0x3F;
        let crc = utils::calc_crc16_ccitt(&fib[..30]);
        fib[30..].copy_from_slice(&crc.to_be_bytes());
        assert!(matches!(
            FicDecoder::decode_fib(&fib).unwrap().figs[0],
            Fig::F0_0(_)
        ));
    }

    #[test]
    fn parses_fig0_2_data_service_with_32bit_sid() {
        let Fig::F0_2(fig) = FicDecoder::decode_fig0(&hex("224401000101c002")).unwrap() else {
            panic!("expected FIG 0/2");
        };
        assert_eq!(fig.services.len(), 1);
        let c = &fig.services[0];
        assert_eq!(c.sid, 0x4401_0001);
        assert_eq!(c.tmid, 3);
        assert_eq!(c.packet_scid, Some(0));
        assert_eq!(c.subchid, None);
        assert!(c.primary);
    }

    #[test]
    fn parses_fig0_2_audio_service() {
        // SId 0x4F32, 1 component, TMId 0, ASCTy 63 (DAB+), SubChId 1, primary
        let Fig::F0_2(fig) = FicDecoder::decode_fig0(&hex("024f32013f06")).unwrap() else {
            panic!("expected FIG 0/2");
        };
        let c = &fig.services[0];
        assert_eq!(
            (c.sid, c.tmid, c.ty, c.subchid),
            (0x4F32, 0, Some(63), Some(1))
        );
        assert!(c.primary);
    }

    #[test]
    fn parses_fig0_3_packet_component() {
        let Fig::F0_3(fig) = FicDecoder::decode_fig0(&hex("0300003c7801")).unwrap() else {
            panic!("expected FIG 0/3");
        };
        let pc = &fig.components[0];
        assert_eq!(pc.scid, 0);
        assert_eq!(pc.subchid, 30);
        assert_eq!(pc.packet_address, 1);
        assert_eq!(pc.dscty, 60);
        assert!(!pc.dg_flag); // data groups are used
    }

    #[test]
    fn parses_fig0_8_long_form() {
        let Fig::F0_8(fig) = FicDecoder::decode_fig0(&hex("2844010001008000")).unwrap() else {
            panic!("expected FIG 0/8");
        };
        let c = &fig.components[0];
        assert_eq!(
            (c.sid, c.scids, c.packet_scid, c.subchid),
            (0x4401_0001, 0, Some(0), None)
        );
    }

    #[test]
    fn parses_fig0_13_spi_with_32bit_sid() {
        let Fig::F0_13(fig) = FicDecoder::decode_fig0(&hex("2d440100010100e101")).unwrap() else {
            panic!("expected FIG 0/13");
        };
        let s = &fig.services[0];
        assert_eq!((s.sid, s.scids), (0x4401_0001, 0));
        assert_eq!(s.uas, vec![tables::UserApplication::Spi]);
    }

    #[test]
    fn parses_fig1_5_data_service_label() {
        let data = hex("05440100014449475f535049202020202020202020fe00");
        let Fig::F1_5(fig) = FicDecoder::decode_fig1(&data).unwrap() else {
            panic!("expected FIG 1/5");
        };
        assert_eq!(fig.sid, 0x4401_0001);
        assert_eq!(fig.label, "DIG_SPI");
        assert_eq!(fig.short_label, "DIG_SPI");
    }

    #[test]
    fn parses_fig0_9_ecc() {
        let Fig::F0_9(fig) = FicDecoder::decode_fig0(&hex("0984e10140e01498")).unwrap() else {
            panic!("expected FIG 0/9");
        };
        assert_eq!(fig.ecc, 0xE1);
    }

    #[test]
    fn parses_fig0_18_announcement_support() {
        // captured: hr Radio, the last service has two clusters
        let data = hex("12d8640002020319d8610002020809d7640002021c1f");
        let Fig::F0_18(fig) = FicDecoder::decode_fig0(&data).unwrap() else {
            panic!("expected FIG 0/18");
        };
        let support = |sid, clusters: &[u8]| ServiceAnnouncements {
            sid,
            flags: 2,
            clusters: clusters.to_vec(),
        };
        assert_eq!(
            fig.services,
            vec![
                support(0xD864, &[0x03, 0x19]),
                support(0xD861, &[0x08, 0x09]),
                support(0xD764, &[0x1C, 0x1F]),
            ]
        );

        // the second service is truncated
        let Fig::F0_18(fig) = FicDecoder::decode_fig0(&data[..13]).unwrap() else {
            panic!("expected FIG 0/18");
        };
        assert_eq!(fig.services.len(), 1);
    }

    #[test]
    fn parses_fig0_19_announcement_switching() {
        // captured: hr Radio, traffic in two clusters
        let Fig::F0_19(fig) = FicDecoder::decode_fig0(&hex("131100028c1a00028b")).unwrap() else {
            panic!("expected FIG 0/19");
        };
        let traffic = |cluster, subchid| AnnouncementSwitching {
            cluster,
            flags: 2,
            subchid,
        };
        assert_eq!(
            fig.announcements,
            vec![traffic(0x11, 12), traffic(0x1A, 11)]
        );
    }

    #[test]
    fn keeps_subchannel_ids_above_30() {
        // SubChId 63, start 0, short form, table index 0
        let Fig::F0_1(fig) = FicDecoder::decode_fig0(&hex("01fc0000")).unwrap() else {
            panic!("expected FIG 0/1");
        };
        assert_eq!(fig.subchannels[0].id, 63);
    }
}
