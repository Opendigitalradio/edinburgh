pub mod dl;

use derive_more::Debug;
use log;

use super::datagroup::MscDataGroup;
use super::mot::MotDecoder;
use crate::utils::calc_crc16_ccitt;
use dl::DlDecoder;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum XPadIndicator {
    Short,
    Variable,
    Extended,
    Reserved,
}

#[derive(Debug, Clone, Copy)]
pub struct FPad {
    pub ci_flag: bool,
    pub xpad_indicator: XPadIndicator,
}

impl From<u8> for FPad {
    fn from(byte: u8) -> Self {
        let ci_flag = byte & 0b1000_0000 != 0;
        let indicator_bits = (byte >> 5) & 0b11;
        let xpad_indicator = match indicator_bits {
            0b00 => XPadIndicator::Short,
            0b01 => XPadIndicator::Variable,
            0b10 => XPadIndicator::Extended,
            _ => XPadIndicator::Reserved,
        };
        FPad {
            ci_flag,
            xpad_indicator,
        }
    }
}

const XPADCI_LEN_LOOKUP: [usize; 8] = [4, 6, 8, 12, 16, 24, 32, 48];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XPadCI {
    pub kind: i8,
    pub len: usize,
}

impl XPadCI {
    pub fn new(len: usize, kind: u8) -> Self {
        Self {
            len,
            kind: kind as i8,
        }
    }
    pub fn from_raw(raw: u8) -> Self {
        let len_index = (raw >> 5) as usize;
        let len = XPADCI_LEN_LOOKUP.get(len_index).copied().unwrap_or(0);
        let kind = raw & 0x1F;
        Self::new(len, kind)
    }
    pub fn reset() -> Self {
        Self { kind: -1, len: 0 }
    }

    pub fn is_valid(&self) -> bool {
        self.kind != -1
    }
}

/// how the bytes of one PAD field are used
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PadUsage {
    /// F-PAD and X-PAD contents indicators
    pub overhead: usize,
    /// dynamic label (X-PAD application types 2 / 3)
    pub dl: usize,
    /// MOT, e.g. SLS (application types 12 / 13 and the data group length indicator)
    pub mot: usize,
    /// other or unknown applications
    pub other: usize,
    /// X-PAD bytes not covered by any subfield
    pub unused: usize,
}

#[derive(Debug)]
pub struct DlDataGroup {
    pub size_needed: usize,
    pub data: Vec<u8>,
}

impl DlDataGroup {
    fn new() -> Self {
        Self {
            size_needed: 2 + 2, // default minimum: header + CRC
            data: Vec::new(),
        }
    }
    fn init(&mut self) {
        self.size_needed = 2 + 2;
        self.data.clear();
    }
    pub fn feed(&mut self, payload: &[u8]) -> Option<Vec<u8>> {
        if payload.is_empty() {
            return None;
        }

        self.data.extend_from_slice(payload);

        let is_command = self.data[0] & 0x10 != 0;
        self.size_needed = if is_command {
            match self.data[0] & 0x0F {
                0b0001 => 2 + 2,
                0b0010 => {
                    if self.data.len() < 3 {
                        return None;
                    }

                    let num_tags = (self.data[2] & 0x03) as usize + 1;
                    2 + (1 + num_tags * 3) + 2
                }
                _ => 2 + 2,
            }
        } else {
            let field_len = (self.data[0] & 0x0F) + 1;
            2 + field_len as usize + 2
        };

        if self.data.len() >= self.size_needed {
            let complete = self.data[..self.size_needed].to_vec();
            let trailing = &self.data[self.size_needed..];

            if !trailing.is_empty() && trailing.iter().any(|&byte| byte != 0x00) {
                log::warn!(
                    "DlDataGroup: oversized payload ({} > {}) - dropping non-zero trailing bytes",
                    self.data.len(),
                    self.size_needed
                );
            }

            self.init();

            let (content, crc) = complete.split_at(complete.len() - 2);
            if crc != calc_crc16_ccitt(content).to_be_bytes() {
                log::warn!("DlDataGroup: CRC mismatch, segment discarded");
                return None;
            }

            Some(complete)
        } else {
            None
        }
    }
}

#[derive(Debug)]
pub struct MotDataGroup {
    pub size_needed: usize,
    pub data: Vec<u8>,
}

impl MotDataGroup {
    fn new() -> Self {
        Self {
            size_needed: 0,
            data: Vec::new(),
        }
    }
    fn init(&mut self, size: usize) {
        self.size_needed = size;
        self.data.clear();
    }

    fn feed(&mut self, data: &[u8]) -> Option<MscDataGroup> {
        let remaining = self.size_needed.saturating_sub(self.data.len());
        self.data
            .extend_from_slice(&data[..data.len().min(remaining)]);

        if self.data.len() == self.size_needed {
            let dg = MscDataGroup::from_bytes(&self.data);
            self.data.clear();
            Some(dg)
        } else {
            None
        }
    }
}

#[derive(Debug)]
pub struct PadDecoder {
    #[allow(dead_code)]
    scid: u8,
    last_xpad_ci: Option<XPadCI>,
    next_dg_size: usize,
    dl_dg: DlDataGroup,
    mot_dg: MotDataGroup,
    dl_decoder: DlDecoder,
    mot_decoder: MotDecoder,
}

impl PadDecoder {
    pub fn new(scid: u8) -> Self {
        Self {
            scid,
            last_xpad_ci: None,
            next_dg_size: 0,
            dl_dg: DlDataGroup::new(),
            mot_dg: MotDataGroup::new(),
            dl_decoder: DlDecoder::new(scid),
            mot_decoder: MotDecoder::new(scid),
        }
    }
    pub fn feed(&mut self, fpad_bytes: &[u8], xpad_bytes: &[u8]) -> PadUsage {
        let mut usage = PadUsage {
            overhead: fpad_bytes.len(),
            ..Default::default()
        };

        if fpad_bytes.len() < 2 {
            log::warn!("PadDecoder: Missing FPAD bytes");
            return usage;
        }

        // DAB+: X-PAD bytes are stored in reverse order
        let xpad: Vec<u8> = xpad_bytes.iter().rev().copied().collect();

        let fpad_type = fpad_bytes[0] >> 6;
        let xpad_ind = (fpad_bytes[0] & 0x30) >> 4;
        let ci_flag = fpad_bytes[1] & 0x02 != 0;

        let prev_xpad_ci = self.last_xpad_ci.take();

        if fpad_type != 0b00 {
            usage.other += xpad.len();
            return usage;
        }

        let (ci_list, ci_header_len) = if ci_flag {
            Self::build_ci_list(&xpad, fpad_bytes)
        } else if xpad_ind == 0b01 || xpad_ind == 0b10 {
            match &prev_xpad_ci {
                // continuation: the whole X-PAD field carries data of the previous application
                Some(prev_ci) if prev_ci.is_valid() => (
                    vec![XPadCI {
                        kind: prev_ci.kind,
                        len: xpad.len(),
                    }],
                    0,
                ),
                // e.g. joined in the middle of a data group
                _ => {
                    usage.other += xpad.len();
                    return usage;
                }
            }
        } else {
            usage.unused += xpad.len();
            return usage;
        };

        if ci_list.is_empty() {
            if let Some(prev_ci) = prev_xpad_ci {
                self.last_xpad_ci = Some(prev_ci);
            }
            usage.overhead += ci_header_len;
            usage.unused += xpad.len().saturating_sub(ci_header_len);
            return usage;
        }

        let payload_len: usize = ci_list.iter().map(|ci| ci.len).sum();
        let announced_len = ci_header_len + payload_len;

        // the subfields may be shorter than the X-PAD field (the rest is unused),
        // but they can not be longer
        if announced_len > xpad.len() {
            log::warn!(
                "PadDecoder: Announced X-PAD length exceeds X-PAD field ({} > {}) — discarding",
                announced_len,
                xpad.len()
            );
            usage.other += xpad.len();
            return usage;
        }

        usage.overhead += ci_header_len;
        usage.unused += xpad.len() - announced_len;

        let mut offset = ci_header_len;
        let mut ci_kind_continued: Option<i8> = None;

        for ci in ci_list.iter() {
            self.process_ci(false, ci, &xpad[offset..offset + ci.len]);
            offset += ci.len;

            match ci.kind {
                1 | 12 | 13 => usage.mot += ci.len,
                2 | 3 => usage.dl += ci.len,
                _ => usage.other += ci.len,
            }

            match ci.kind {
                1 => ci_kind_continued = Some(1),
                2 | 3 => ci_kind_continued = Some(3),
                12 | 13 => ci_kind_continued = Some(13),
                _ => {}
            }
        }

        // set up last_xpad_ci for continuation next time:
        if let Some(kind) = ci_kind_continued {
            self.last_xpad_ci = Some(XPadCI {
                kind,
                len: announced_len,
            });
        } else {
            log::debug!("No continuation set for last_xpad_ci");
        }

        usage
    }

    fn build_ci_list(xpad: &[u8], fpad: &[u8]) -> (Vec<XPadCI>, usize) {
        let mut ci_list = Vec::new();
        let mut ci_header_len = 0;

        if fpad.len() < 2 {
            return (ci_list, ci_header_len);
        }

        let fpad_type = fpad[0] >> 6;
        let xpad_ind = (fpad[0] & 0x30) >> 4;
        let ci_flag = fpad[1] & 0x02 != 0;

        if fpad_type != 0b00 || !ci_flag {
            return (ci_list, ci_header_len);
        }

        match xpad_ind {
            0b01 => {
                // short format: 1 byte
                if !xpad.is_empty() {
                    let kind = xpad[0] & 0x1F;
                    if kind != 0 {
                        ci_list.push(XPadCI::new(3, kind));
                        ci_header_len = 1;
                    }
                }
            }
            0b10 => {
                // long format: multiple CIs
                for &raw in xpad.iter().take(4) {
                    let kind = raw & 0x1F;
                    ci_header_len += 1;
                    if kind == 0 {
                        break;
                    }
                    ci_list.push(XPadCI::from_raw(raw));
                }
            }
            _ => {}
        }

        (ci_list, ci_header_len)
    }

    fn process_ci(&mut self, is_continuation: bool, ci: &XPadCI, payload: &[u8]) {
        match ci.kind {
            1 => {
                // DGLI - Data Group Length Indicator
                let dg_size = ((payload[0] & 0x3F) as u16) << 8 | payload[1] as u16;
                self.next_dg_size = dg_size as usize;
            }
            2 | 3 => {
                let is_start = ci.kind == 2 && !is_continuation;

                if is_start {
                    self.dl_dg.init();
                } else if self.dl_dg.data.is_empty() {
                    log::debug!("PadDecoder: discarding DL continuation without active data group");
                    return;
                }

                if let Some(data) = self.dl_dg.feed(payload) {
                    self.dl_decoder.feed(&data);
                }
            }
            12 | 13 => {
                let is_start = ci.kind == 12 && !is_continuation;
                if is_start {
                    // MOT start. initialize DG
                    self.mot_dg.init(self.next_dg_size);
                    self.next_dg_size = 0;
                }

                if let Some(dg) = self.mot_dg.feed(payload) {
                    self.mot_decoder.feed(&dg);
                }
            }
            4..=11 => {
                // User Defined - ETSI EN 300 401 V2.1.1 (2017-01)
                log::debug!(
                    "CI: SCID: {} kind: {} - {} bytes - data: {:?}",
                    self.scid,
                    ci.kind,
                    ci.len,
                    payload
                );
            }
            _ => log::warn!("Unhandled CI type: {}", ci.kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{calc_crc16_ccitt, DlDataGroup, PadDecoder, PadUsage};

    fn with_crc(content: &[u8]) -> Vec<u8> {
        [content, &calc_crc16_ccitt(content).to_be_bytes()].concat()
    }

    // F-PAD: type 00, variable size X-PAD, CI flag
    const FPAD_CI: [u8; 2] = [0x20, 0x02];
    const FPAD_CONTINUATION: [u8; 2] = [0x20, 0x00];

    // X-PAD is carried in reverse order in DAB+ AUs
    fn reversed(xpad: &[u8]) -> Vec<u8> {
        xpad.iter().rev().copied().collect()
    }

    #[test]
    fn accounts_variable_xpad_with_unused_bytes() {
        let mut pad = PadDecoder::new(1);
        // CI list: DL start (4 bytes), end marker - 4 bytes DL - 2 unused bytes
        let xpad = [0x02, 0x00, 0x40, 0x00, b'a', b'b', 0x00, 0x00];

        let usage = pad.feed(&FPAD_CI, &reversed(&xpad));
        assert_eq!(
            usage,
            PadUsage {
                overhead: 4,
                dl: 4,
                unused: 2,
                ..Default::default()
            }
        );
    }

    #[test]
    fn continuation_uses_the_whole_xpad_field() {
        let mut pad = PadDecoder::new(1);
        pad.feed(&FPAD_CI, &reversed(&[0x02, 0x00, 0x40, 0x00, b'a', b'b']));

        // the next X-PAD field has a different size than the previous one
        let usage = pad.feed(&FPAD_CONTINUATION, &reversed(&[b'c'; 7]));
        assert_eq!((usage.dl, usage.overhead, usage.other), (7, 2, 0));
    }

    #[test]
    fn accounts_mot_with_data_group_length_indicator() {
        let mut pad = PadDecoder::new(1);
        // CI list: DGLI (4 bytes), MOT start (6 bytes), end marker
        let mut xpad = vec![0x01, 0x2C, 0x00];
        xpad.extend([0x00, 0x20, 0x00, 0x00]);
        xpad.extend([0u8; 6]);

        let usage = pad.feed(&FPAD_CI, &reversed(&xpad));
        assert_eq!((usage.mot, usage.overhead, usage.unused), (10, 5, 0));
    }

    #[test]
    fn rejects_subfields_longer_than_the_xpad_field() {
        let mut pad = PadDecoder::new(1);
        // MOT start announces 6 bytes, only 2 present
        let usage = pad.feed(&FPAD_CI, &reversed(&[0x2C, 0x00, 0x00, 0x00]));
        assert_eq!((usage.other, usage.mot), (4, 0));
    }

    #[test]
    fn dl_data_group_resets_before_new_start() {
        let mut dg = DlDataGroup::new();

        assert!(dg.feed(&[0x41, 0x00, 0xAA]).is_none());
        assert_eq!(dg.size_needed, 6);

        dg.init();

        let segment = with_crc(&[0x41, 0x00, b'P', b'a']);
        let complete = dg
            .feed(&segment)
            .expect("new DL data group should complete cleanly");

        assert_eq!(complete, segment);
        assert!(dg.data.is_empty());
    }

    #[test]
    fn discards_dl_segment_with_crc_error() {
        let mut dg = DlDataGroup::new();
        let segment = with_crc(&[0x61, 0x00, b'P', b'a']);
        let mut damaged = segment.clone();
        damaged[3] ^= 0x01;

        assert!(dg.feed(&damaged).is_none());
        // the next one is not affected
        assert_eq!(dg.feed(&segment), Some(segment));
    }

    #[test]
    fn dl_plus_command_uses_tag_count_for_length() {
        let mut dg = DlDataGroup::new();

        let one_tag = dg
            .feed(&with_crc(&[0x12, 0x00, 0x00, 0x04, 0x00, 0x02]))
            .expect("one-tag DL+ command should complete at 8 bytes");
        assert_eq!(one_tag.len(), 8);

        let mut padded = with_crc(&[0x12, 0x00, 0x01, 0x04, 0x00, 0x02, 0x01, 0x03, 0x04]);
        padded.push(0x00);
        let two_tags = dg
            .feed(&padded)
            .expect("two-tag DL+ command should complete with trailing padding dropped");
        assert_eq!(two_tags.len(), 11);
    }
}
