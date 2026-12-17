pub mod dl;

use derive_more::Debug;
use log;
use serde::Serialize;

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

/// X-PAD length if "X-PAD Ind" is short
const SHORT_XPAD_LEN: usize = 4;
/// X-PAD data group of the data group length indicator: length and CRC
const DGLI_LEN: usize = 4;

/// Encoding faults that make a receiver lose data if it follows the standards.
/// Not counted for what follows a reception error.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PadFaults {
    /// X-PAD fields with another length than announced by the X-PAD indicator or the contents
    /// indicators, to be discarded (TS 102 563, 5.4.3)
    pub length_mismatch: u32,
    /// X-PAD fields without contents indicators, but not as long as the previous one
    /// (EN 300 401, 7.4.2.2)
    pub missing_ci: u32,
    /// MSC data groups started without a data group length indicator (EN 300 401, 7.4.5.1)
    pub missing_dgli: u32,
    /// dynamic label segments with a CRC error
    pub dl_crc: u32,
    /// MSC data groups and data group length indicators with a CRC error
    pub mot_crc: u32,
}

impl PadFaults {
    pub fn total(&self) -> u32 {
        self.length_mismatch + self.missing_ci + self.missing_dgli + self.dl_crc + self.mot_crc
    }
}

impl std::ops::AddAssign for PadFaults {
    fn add_assign(&mut self, other: Self) {
        self.length_mismatch += other.length_mismatch;
        self.missing_ci += other.missing_ci;
        self.missing_dgli += other.missing_dgli;
        self.dl_crc += other.dl_crc;
        self.mot_crc += other.mot_crc;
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
    pub faults: PadFaults,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PadCrcError;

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
    /// returns the data group when it is complete, or an error if its CRC is wrong
    pub fn feed(&mut self, payload: &[u8]) -> Result<Option<Vec<u8>>, PadCrcError> {
        if payload.is_empty() {
            return Ok(None);
        }

        self.data.extend_from_slice(payload);

        let is_command = self.data[0] & 0x10 != 0;
        self.size_needed = if is_command {
            match self.data[0] & 0x0F {
                0b0001 => 2 + 2,
                0b0010 => {
                    if self.data.len() < 3 {
                        return Ok(None);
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
                return Err(PadCrcError);
            }

            Ok(Some(complete))
        } else {
            Ok(None)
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
        // none active: padding after the previous one, or joined in the middle
        if self.size_needed == 0 {
            return None;
        }

        let remaining = self.size_needed.saturating_sub(self.data.len());
        self.data
            .extend_from_slice(&data[..data.len().min(remaining)]);

        if self.data.len() == self.size_needed {
            let dg = MscDataGroup::from_bytes(&self.data);
            self.init(0);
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
    // length of the previous X-PAD field, None if unknown (start, reception error)
    last_xpad_len: Option<usize>,
    // X-PAD data group of the data group length indicator
    dgli: Vec<u8>,
    next_dg_size: Option<usize>,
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
            last_xpad_len: None,
            dgli: Vec::new(),
            next_dg_size: None,
            dl_dg: DlDataGroup::new(),
            mot_dg: MotDataGroup::new(),
            dl_decoder: DlDecoder::new(scid),
            mot_decoder: MotDecoder::new(scid),
        }
    }

    /// One or more AUs were lost: what they continued or started can not be completed.
    pub fn lost(&mut self) {
        self.last_xpad_ci = None;
        self.last_xpad_len = None;
        self.dgli.clear();
        self.next_dg_size = None;
        self.dl_dg.init();
        self.mot_dg.init(0);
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

        // compared with the previous AU that has an X-PAD field, others may be in between
        let prev_xpad_len = if xpad.is_empty() {
            self.last_xpad_len
        } else {
            self.last_xpad_len.replace(xpad.len())
        };

        let length_valid = match xpad_ind {
            0b00 => xpad.is_empty(),
            0b01 => xpad.len() == SHORT_XPAD_LEN,
            _ => true,
        };
        if !length_valid {
            usage.faults.length_mismatch += 1;
        }
        if xpad_ind == 0b10 && !ci_flag && prev_xpad_len.is_some_and(|len| len != xpad.len()) {
            usage.faults.missing_ci += 1;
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
            // no X-PAD: the data group may be continued in a later AU
            self.last_xpad_ci = prev_xpad_ci;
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

        // both are faults, but subfields shorter than the X-PAD field can still be decoded
        if announced_len != xpad.len() && length_valid {
            usage.faults.length_mismatch += 1;
        }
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
            self.process_ci(
                !ci_flag,
                ci,
                &xpad[offset..offset + ci.len],
                prev_xpad_len.is_some(),
                &mut usage.faults,
            );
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

    // `synced`: the previous X-PAD field was received
    fn process_ci(
        &mut self,
        is_continuation: bool,
        ci: &XPadCI,
        payload: &[u8],
        synced: bool,
        faults: &mut PadFaults,
    ) {
        match ci.kind {
            1 => {
                // DGLI - Data Group Length Indicator
                // in short X-PAD it takes two fields
                if !is_continuation {
                    self.dgli.clear();
                    self.next_dg_size = None;
                } else if self.dgli.is_empty() || self.dgli.len() >= DGLI_LEN {
                    return;
                }
                self.dgli.extend_from_slice(payload);

                if let Some(&[l0, l1, c0, c1]) = self.dgli.first_chunk::<DGLI_LEN>() {
                    if calc_crc16_ccitt(&[l0, l1]) == u16::from_be_bytes([c0, c1]) {
                        self.next_dg_size = Some(u16::from_be_bytes([l0 & 0x3F, l1]) as usize);
                    } else {
                        log::debug!("PadDecoder: data group length indicator with CRC error");
                        faults.mot_crc += 1;
                    }
                }
            }
            2 | 3 => {
                let is_start = ci.kind == 2 && !is_continuation;

                if is_start {
                    self.dl_dg.init();
                } else if self.dl_dg.data.is_empty() {
                    log::debug!("PadDecoder: discarding DL continuation without active data group");
                    return;
                }

                match self.dl_dg.feed(payload) {
                    Ok(Some(data)) => {
                        self.dl_decoder.feed(&data);
                    }
                    Ok(None) => {}
                    Err(PadCrcError) => faults.dl_crc += 1,
                }
            }
            12 | 13 => {
                let is_start = ci.kind == 12 && !is_continuation;
                if is_start {
                    // MOT start. initialize DG
                    if self.dgli.is_empty() && synced {
                        faults.missing_dgli += 1;
                    }
                    self.dgli.clear();
                    self.mot_dg.init(self.next_dg_size.take().unwrap_or(0));
                }

                if let Some(dg) = self.mot_dg.feed(payload) {
                    if !dg.is_valid {
                        faults.mot_crc += 1;
                    }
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
    use super::{calc_crc16_ccitt, DlDataGroup, PadCrcError, PadDecoder, PadFaults, PadUsage};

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
                faults: PadFaults {
                    length_mismatch: 1,
                    ..Default::default()
                },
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
        assert_eq!(usage.faults.missing_ci, 1);
    }

    #[test]
    fn accounts_mot_with_data_group_length_indicator() {
        let mut pad = PadDecoder::new(1);
        // CI list: DGLI (4 bytes), MOT start (6 bytes), end marker
        let mut xpad = vec![0x01, 0x2C, 0x00];
        xpad.extend(with_crc(&[0x00, 0x20]));
        xpad.extend([0u8; 6]);

        let usage = pad.feed(&FPAD_CI, &reversed(&xpad));
        assert_eq!((usage.mot, usage.overhead, usage.unused), (10, 5, 0));
        assert_eq!(usage.faults, PadFaults::default());
    }

    #[test]
    fn rejects_subfields_longer_than_the_xpad_field() {
        let mut pad = PadDecoder::new(1);
        // MOT start announces 6 bytes, only 2 present
        let usage = pad.feed(&FPAD_CI, &reversed(&[0x2C, 0x00, 0x00, 0x00]));
        assert_eq!((usage.other, usage.mot), (4, 0));
    }

    // an MSC data group of 10 bytes: header, 6 bytes, CRC
    fn msc_data_group() -> Vec<u8> {
        with_crc(&[0x40, 0x00, 1, 2, 3, 4, 5, 6])
    }

    #[test]
    fn data_group_may_be_continued_after_an_au_without_xpad() {
        let mut pad = PadDecoder::new(1);
        let segment = with_crc(&[0x65, 0x00, b'a', b'b', b'c', b'd', b'e', b'f']);
        // one subfield of 6 bytes, end marker - then 8 bytes as the field before
        pad.feed(
            &FPAD_CI,
            &reversed(&[&[0x22, 0x00], &segment[..6]].concat()),
        );
        assert_eq!(pad.feed(&[0x00, 0x00], &[]), {
            PadUsage {
                overhead: 2,
                ..Default::default()
            }
        });
        let mut rest = segment[6..].to_vec();
        rest.resize(8, 0);
        let usage = pad.feed(&FPAD_CONTINUATION, &reversed(&rest));
        assert_eq!((usage.dl, usage.faults), (8, PadFaults::default()));
        // the segment is complete
        assert!(pad.dl_dg.data.is_empty());
    }

    #[test]
    fn reads_the_data_group_length_from_two_short_xpad_fields() {
        const CI: [u8; 2] = [0x10, 0x02];
        const CONTINUATION: [u8; 2] = [0x10, 0x00];
        let mut pad = PadDecoder::new(1);
        let dgli = with_crc(&[0x00, 10]);
        let dg = msc_data_group();

        let mut faults = PadFaults::default();
        for (fpad, xpad) in [
            (CI, [&[0x01], &dgli[..3]].concat()),
            (CONTINUATION, vec![dgli[3], 0, 0, 0]),
            (CI, [&[0x0C], &dg[..3]].concat()),
            (CONTINUATION, dg[3..7].to_vec()),
        ] {
            faults += pad.feed(&fpad, &reversed(&xpad)).faults;
        }
        assert_eq!((pad.mot_dg.size_needed, pad.mot_dg.data.len()), (10, 7));

        faults += pad
            .feed(&CONTINUATION, &reversed(&[dg[7], dg[8], dg[9], 0]))
            .faults;
        assert_eq!(faults, PadFaults::default());
        assert_eq!(pad.mot_dg.size_needed, 0);
    }

    #[test]
    fn counts_mot_faults() {
        // DGLI (4 bytes), MOT start (12 bytes), end marker
        let field = |dgli: &[u8], dg: &[u8]| {
            let mut xpad = [&[0x01, 0x6C, 0x00], dgli, dg].concat();
            xpad.resize(3 + 4 + 12, 0);
            reversed(&xpad)
        };
        let (dgli, dg) = (with_crc(&[0x00, 10]), msc_data_group());
        let mut pad = PadDecoder::new(1);
        let mut faults = |xpad: &[u8]| pad.feed(&FPAD_CI, xpad).faults;
        let mot_crc = PadFaults {
            mot_crc: 1,
            ..Default::default()
        };

        assert_eq!(faults(&field(&dgli, &dg)), PadFaults::default());
        // damaged data group, damaged length
        let mut damaged = dg.clone();
        damaged[4] ^= 1;
        assert_eq!(faults(&field(&dgli, &damaged)), mot_crc);
        assert_eq!(faults(&field(&[0, 11, dgli[2], dgli[3]], &dg)), mot_crc);

        // no length at all
        let mut xpad = [&[0x6C, 0x00], dg.as_slice()].concat();
        xpad.resize(2 + 12, 0);
        assert_eq!(faults(&reversed(&xpad)).missing_dgli, 1);
    }

    #[test]
    fn checks_the_length_given_by_the_xpad_indicator() {
        let mut pad = PadDecoder::new(1);
        // short X-PAD with 5 bytes, no X-PAD with 4 bytes
        let usage = pad.feed(&[0x10, 0x00], &[0; 5]);
        assert_eq!(usage.faults.length_mismatch, 1);
        let usage = pad.feed(&[0x00, 0x00], &[0; 4]);
        assert_eq!(usage.faults.length_mismatch, 1);
    }

    #[test]
    fn counts_no_faults_after_a_reception_error() {
        let mut pad = PadDecoder::new(1);
        pad.feed(&FPAD_CI, &reversed(&[0x02, 0x00, 0x45, 0x00, b'a', b'b']));
        pad.lost();

        // another length, and a data group without the lost length indicator
        let usage = pad.feed(&FPAD_CONTINUATION, &[0; 9]);
        assert_eq!(usage.faults, PadFaults::default());
        pad.lost();
        let usage = pad.feed(&FPAD_CI, &reversed(&[0x0C, 0x00, 0, 0, 0, 0]));
        assert_eq!(usage.faults, PadFaults::default());
    }

    #[test]
    fn dl_data_group_resets_before_new_start() {
        let mut dg = DlDataGroup::new();

        assert_eq!(dg.feed(&[0x41, 0x00, 0xAA]), Ok(None));
        assert_eq!(dg.size_needed, 6);

        dg.init();

        let segment = with_crc(&[0x41, 0x00, b'P', b'a']);
        let complete = dg
            .feed(&segment)
            .unwrap()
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

        assert_eq!(dg.feed(&damaged), Err(PadCrcError));
        // the next one is not affected
        assert_eq!(dg.feed(&segment), Ok(Some(segment)));
    }

    #[test]
    fn dl_plus_command_uses_tag_count_for_length() {
        let mut dg = DlDataGroup::new();

        let one_tag = dg
            .feed(&with_crc(&[0x12, 0x00, 0x00, 0x04, 0x00, 0x02]))
            .unwrap()
            .expect("one-tag DL+ command should complete at 8 bytes");
        assert_eq!(one_tag.len(), 8);

        let mut padded = with_crc(&[0x12, 0x00, 0x01, 0x04, 0x00, 0x02, 0x01, 0x03, 0x04]);
        padded.push(0x00);
        let two_tags = dg
            .feed(&padded)
            .unwrap()
            .expect("two-tag DL+ command should complete with trailing padding dropped");
        assert_eq!(two_tags.len(), 11);
    }
}
