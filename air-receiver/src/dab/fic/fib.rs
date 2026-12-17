//! Receiver configuration from CRC-valid FIBs. Service metadata is forwarded
//! unchanged in EDI for downstream consumers to parse.

use std::collections::BTreeMap;

use tracing::{debug, info, warn};

use crate::dab::charsets;

pub const CIF_COUNT_MODULO: u16 = 5000;
// Match the downstream ensemble parser's MCI ageing and collection windows.
const ENTRY_TIMEOUT_CIFS: u64 = 2000 / 24;
const SWEEP_INTERVAL_CIFS: u64 = 40;
const NEXT_CONFIG_MIN_CIFS: u64 = 2 * 96 / 24;

#[derive(Debug, Default, Clone)]
pub struct EnsembleInfo {
    pub ensemble_id: Option<u16>,
    pub ensemble_label: Option<String>,
    pub cif_count: Option<u16>,
    pub subchannels: BTreeMap<u8, SubchannelInfo>,
    next_subchannels: Option<BTreeMap<u8, SubchannelInfo>>,
    change: Option<Change>,
    cif_clock: u64,
    last_sweep: u64,
    last_seen: BTreeMap<u8, u64>,
    next_since: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
struct Change {
    at: u64,
    flags: u8,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SubchannelInfo {
    pub id: u8,
    pub start_addr: u16,
    pub sub_size: u16,
    pub protection_level: u8,
    pub is_eep: bool,
    pub eep_option: u8,
    pub uep_table_index: Option<u8>,
    pub bitrate: u16,
}

impl SubchannelInfo {
    /// ETI/EDI transport protection level (ETSI ETS 300 799).
    pub fn tpl(&self) -> u8 {
        if self.is_eep {
            0x20 | (self.eep_option << 2) | self.protection_level
        } else {
            0x10 | self.protection_level.saturating_sub(1)
        }
    }
}

/// Iterate FIGs without letting malformed lengths read beyond the FIB payload.
fn figures(fib: &[u8; 32]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut remaining = &fib[..30];
    std::iter::from_fn(move || {
        let header = *remaining.first()?;
        let length = usize::from(header & 0x1f);
        if header == 0xff || length == 0 || length + 1 > remaining.len() {
            remaining = &[];
            return None;
        }
        let data = &remaining[1..=length];
        remaining = &remaining[length + 1..];
        Some((header >> 5, data))
    })
}

/// A current-ensemble FIG 0/0 announcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnsembleAnnouncement {
    pub ensemble_id: u16,
    pub cif_count: u16,
}

/// Read current ensemble identity and counter. Call only on a CRC-valid FIB.
pub fn ensemble_announcement(fib: &[u8; 32]) -> Option<EnsembleAnnouncement> {
    figures(fib).find_map(|(kind, data)| {
        if kind != 0 || data.len() < 5 || data[0] != 0 {
            return None;
        }
        let high = u16::from(data[3] & 0x1f);
        let low = u16::from(data[4]);
        (high < 20 && low < 250).then_some(EnsembleAnnouncement {
            ensemble_id: u16::from_be_bytes([data[1], data[2]]),
            cif_count: high * 250 + low,
        })
    })
}

/// Read a current-ensemble FIG 0/0 counter. Call only on a CRC-valid FIB.
pub fn fic_cif_count(fib: &[u8; 32]) -> Option<u16> {
    ensemble_announcement(fib).map(|announcement| announcement.cif_count)
}

impl EnsembleInfo {
    pub fn new() -> Self {
        Self::default()
    }

    /// Advance before parsing the FIBs belonging to this CIF, just as the
    /// downstream ensemble parser applies a pending configuration at its boundary.
    pub fn advance_to(&mut self, count: u16) {
        if let Some(previous) = self.cif_count {
            self.cif_clock += u64::from((count + CIF_COUNT_MODULO - previous) % CIF_COUNT_MODULO);
        }
        self.cif_count = Some(count);
        if self
            .change
            .is_some_and(|change| self.cif_clock >= change.at)
        {
            let change = self.change.take().unwrap();
            if change.flags & 1 != 0 {
                let collected_long_enough = self
                    .next_since
                    .take()
                    .is_some_and(|since| self.cif_clock - since >= NEXT_CONFIG_MIN_CIFS);
                match self
                    .next_subchannels
                    .take()
                    .filter(|_| collected_long_enough)
                {
                    Some(next) => self.subchannels = next,
                    None => {
                        warn!("Subchannel reconfiguration without a next configuration; collecting current FIGs again");
                        self.subchannels.clear();
                    }
                }
                self.last_seen = self
                    .subchannels
                    .keys()
                    .map(|&id| (id, self.cif_clock))
                    .collect();
                info!(cif_count = count, "Applied subchannel reconfiguration");
            }
        }
        if self.cif_clock - self.last_sweep >= SWEEP_INTERVAL_CIFS {
            self.last_sweep = self.cif_clock;
            self.last_seen
                .retain(|_, seen| self.cif_clock - *seen <= ENTRY_TIMEOUT_CIFS);
            self.subchannels
                .retain(|id, _| self.last_seen.contains_key(id));
        }
    }

    pub fn parse_fib(&mut self, fib: &[u8; 32]) {
        for (kind, data) in figures(fib) {
            match kind {
                0 if data[0] & 0x40 == 0 => {
                    let next = data[0] & 0x80 != 0;
                    match data[0] & 0x1f {
                        0 if !next => self.parse_ensemble(&data[1..]),
                        1 => {
                            let mut updates = BTreeMap::new();
                            parse_subchannels(&data[1..], &mut updates);
                            if next {
                                self.next_since.get_or_insert(self.cif_clock);
                                self.next_subchannels
                                    .get_or_insert_with(BTreeMap::new)
                                    .extend(updates);
                            } else {
                                for &id in updates.keys() {
                                    self.last_seen.insert(id, self.cif_clock);
                                }
                                self.subchannels.extend(updates);
                            }
                        }
                        _ => {}
                    }
                }
                1 if data[0] & 0x0f == 0 && data.len() >= 19 => {
                    let eid = u16::from_be_bytes([data[1], data[2]]);
                    if self.ensemble_id == Some(eid) {
                        let label = decode_label(&data[3..19], data[0] >> 4);
                        if self.ensemble_label.as_ref() != Some(&label) {
                            info!(ensemble_id = format_args!("{eid:04X}"), %label, "Received ensemble");
                            self.ensemble_label = Some(label);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn parse_ensemble(&mut self, data: &[u8]) {
        if data.len() < 4 || data[2] & 0x1f >= 20 || data[3] >= 250 {
            return;
        }
        let eid = u16::from_be_bytes([data[0], data[1]]);
        if self.ensemble_id.is_some_and(|previous| previous != eid) {
            self.subchannels.clear();
            self.next_subchannels = None;
            self.change = None;
            self.ensemble_label = None;
            self.last_seen.clear();
            self.next_since = None;
            info!(
                ensemble_id = format_args!("{eid:04X}"),
                "Received a different ensemble"
            );
        }
        self.ensemble_id = Some(eid);
        let flags = data[2] >> 6;
        if flags == 0 {
            self.change = None;
            self.next_subchannels = None;
            self.next_since = None;
        } else if let Some(&occurrence) = data.get(4).filter(|&&value| value < 250) {
            let ahead = (u16::from(occurrence) + 250 - u16::from(data[3])) % 250;
            let at = self.cif_clock + u64::from(ahead);
            if self.change.is_none_or(|change| change.at != at) {
                debug!(flags, ahead, "Subchannel reconfiguration announced");
            }
            self.change = Some(Change { at, flags });
        }
    }
}

fn parse_subchannels(mut data: &[u8], subchannels: &mut BTreeMap<u8, SubchannelInfo>) {
    while data.len() >= 3 {
        let id = data[0] >> 2;
        let start_addr = (u16::from(data[0] & 3) << 8) | u16::from(data[1]);
        let mut config = SubchannelInfo {
            id,
            start_addr,
            ..SubchannelInfo::default()
        };
        if data[2] & 0x80 == 0 {
            if data[2] & 0x40 != 0 {
                data = &data[3..];
                continue;
            }
            let index = data[2] & 0x3f;
            let (size, bitrate, protection) = uep_table(index);
            config.sub_size = size;
            config.bitrate = bitrate;
            config.protection_level = protection;
            config.uep_table_index = Some(index);
            data = &data[3..];
        } else {
            if data.len() < 4 {
                break;
            }
            config.is_eep = true;
            config.eep_option = (data[2] >> 4) & 7;
            config.protection_level = (data[2] >> 2) & 3;
            config.sub_size = (u16::from(data[2] & 3) << 8) | u16::from(data[3]);
            config.bitrate =
                eep_bitrate(config.sub_size, config.eep_option, config.protection_level);
            data = &data[4..];
        }
        subchannels.insert(id, config);
    }
}

fn decode_label(bytes: &[u8], charset: u8) -> String {
    let bytes = trim_label_padding(bytes);
    match charset {
        0 => charsets::ebu_latin_to_utf8(bytes).trim_end().to_string(),
        // charset 6 = UTF-8
        6 => String::from_utf8_lossy(bytes).trim_end().to_string(),
        // Others: fallback to lossy UTF-8
        _ => String::from_utf8_lossy(bytes).trim_end().to_string(),
    }
}

fn trim_label_padding(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], 0x00 | 0x20 | 0xFF) {
        end -= 1;
    }
    &bytes[..end]
}

fn uep_table(index: u8) -> (u16, u16, u8) {
    // Complete ETSI EN 300 401 FIG 0/1 short-form table. UEP level 1
    // is strongest and level 5 weakest. Keep all 64 rows: omitting rows
    // shifts every later on-air index and selects the wrong bitrate/FEC profile.
    const TABLE: [(u16, u16, u8); 64] = [
        (16, 32, 5),
        (21, 32, 4),
        (24, 32, 3),
        (29, 32, 2),
        (35, 32, 1),
        (24, 48, 5),
        (29, 48, 4),
        (35, 48, 3),
        (42, 48, 2),
        (52, 48, 1),
        (29, 56, 5),
        (35, 56, 4),
        (42, 56, 3),
        (52, 56, 2),
        (32, 64, 5),
        (42, 64, 4),
        (48, 64, 3),
        (58, 64, 2),
        (70, 64, 1),
        (40, 80, 5),
        (52, 80, 4),
        (58, 80, 3),
        (70, 80, 2),
        (84, 80, 1),
        (48, 96, 5),
        (58, 96, 4),
        (70, 96, 3),
        (84, 96, 2),
        (104, 96, 1),
        (58, 112, 5),
        (70, 112, 4),
        (84, 112, 3),
        (104, 112, 2),
        (64, 128, 5),
        (84, 128, 4),
        (96, 128, 3),
        (116, 128, 2),
        (140, 128, 1),
        (80, 160, 5),
        (104, 160, 4),
        (116, 160, 3),
        (140, 160, 2),
        (168, 160, 1),
        (96, 192, 5),
        (116, 192, 4),
        (140, 192, 3),
        (168, 192, 2),
        (208, 192, 1),
        (116, 224, 5),
        (140, 224, 4),
        (168, 224, 3),
        (208, 224, 2),
        (232, 224, 1),
        (128, 256, 5),
        (168, 256, 4),
        (192, 256, 3),
        (232, 256, 2),
        (280, 256, 1),
        (160, 320, 5),
        (208, 320, 4),
        (280, 320, 2),
        (192, 384, 5),
        (280, 384, 3),
        (416, 384, 1),
    ];
    TABLE[index as usize]
}

fn eep_bitrate(size: u16, option: u8, level: u8) -> u16 {
    let factor = match option {
        0 => [12, 8, 6, 4][usize::from(level)],
        1 => [27, 21, 18, 15][usize::from(level)],
        _ => return 0,
    };
    if !size.is_multiple_of(factor) {
        return 0;
    }
    size / factor * if option == 0 { 8 } else { 32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fib(figs: &[(u8, &[u8])]) -> [u8; 32] {
        let mut fib = [0xff; 32];
        let mut offset = 0;
        for &(kind, data) in figs {
            fib[offset] = (kind << 5) | data.len() as u8;
            fib[offset + 1..offset + 1 + data.len()].copy_from_slice(data);
            offset += data.len() + 1;
        }
        fib
    }

    #[test]
    fn ignores_other_ensemble_and_next_configuration_until_occurrence() {
        let mut ensemble = EnsembleInfo::new();
        ensemble.advance_to(241);
        ensemble.parse_fib(&fib(&[
            (0, &[0, 0x40, 1, 0xc0, 241, 1]),
            (0, &[1, 4, 0, 0x88, 48]),
            (0, &[0x81, 8, 0, 0x88, 48]),
            (0, &[0x41, 12, 0, 0x88, 48]),
        ]));
        assert_eq!(
            ensemble.subchannels.keys().copied().collect::<Vec<_>>(),
            [1]
        );
        ensemble.advance_to(250);
        assert!(ensemble.subchannels.contains_key(&1));
        ensemble.advance_to(251);
        assert_eq!(
            ensemble.subchannels.keys().copied().collect::<Vec<_>>(),
            [2]
        );
    }

    #[test]
    fn switches_configuration_across_counter_wrap() {
        let mut ensemble = EnsembleInfo::new();
        ensemble.advance_to(4990);
        ensemble.parse_fib(&fib(&[
            (0, &[0, 0x40, 1, 0xd3, 240, 1]),
            (0, &[1, 4, 0, 0x88, 48]),
            (0, &[0x81, 8, 0, 0x88, 48]),
        ]));
        ensemble.advance_to(1);
        assert_eq!(
            ensemble.subchannels.keys().copied().collect::<Vec<_>>(),
            [2]
        );
    }

    #[test]
    fn expires_subchannels_when_the_reconfiguration_announcement_was_lost() {
        let mut ensemble = EnsembleInfo::new();
        ensemble.advance_to(0);
        ensemble.parse_fib(&fib(&[(0, &[1, 4, 0, 0x88, 48])]));
        assert_eq!(ensemble.subchannels.len(), 1);
        ensemble.advance_to(100);
        assert!(ensemble.subchannels.is_empty());
    }

    #[test]
    fn rejects_next_configuration_collected_too_late() {
        let mut ensemble = EnsembleInfo::new();
        ensemble.advance_to(249);
        ensemble.parse_fib(&fib(&[
            (0, &[0, 0x40, 1, 0xc0, 249, 1]),
            (0, &[1, 4, 0, 0x88, 48]),
            (0, &[0x81, 8, 0, 0x88, 48]),
        ]));
        ensemble.advance_to(251);
        assert!(ensemble.subchannels.is_empty());
    }

    #[test]
    fn validates_cif_counter_ranges_and_current_ensemble_flags() {
        assert_eq!(
            fic_cif_count(&fib(&[(0, &[0, 0x40, 1, 19, 249])])),
            Some(4999)
        );
        for data in [
            [0, 0x40, 1, 20, 0],
            [0, 0x40, 1, 0, 250],
            [0x40, 0x40, 1, 0, 0],
            [0x80, 0x40, 1, 0, 0],
        ] {
            assert_eq!(fic_cif_count(&fib(&[(0, &data)])), None);
        }
    }

    #[test]
    fn encodes_eep_b_option_in_transport_protection() {
        let config = SubchannelInfo {
            is_eep: true,
            eep_option: 1,
            protection_level: 2,
            ..Default::default()
        };
        assert_eq!(config.tpl(), 0x26);
    }

    #[test]
    fn decodes_labels_and_uep_table_sizes() {
        assert_eq!(decode_label(b"NOVA\0\0 ", 0), "NOVA");
        for index in 0..64 {
            let (size, bitrate, level) = uep_table(index);
            let coding = crate::dab::fec::uep::profile(bitrate, level).unwrap();
            let expected = crate::dab::fec::uep::punctured_size(&coding);
            assert!(size as usize * 64 >= expected);
            assert!(size as usize * 64 - expected <= 8);
        }
    }
}
