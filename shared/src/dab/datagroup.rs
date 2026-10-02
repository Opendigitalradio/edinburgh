use derive_more::Debug;

use crate::utils::calc_crc16_ccitt;

// MSC data group - ETSI EN 300 401 clause 5.3.3
// used in X-PAD (MOT SLS) and in packet mode (MOT directory / SPI)
#[derive(Debug)]
pub struct MscDataGroup {
    pub is_valid: bool,
    pub extension_flag: bool,
    pub segment_flag: bool,
    pub user_access_flag: bool,
    pub seg_type: u8,
    pub continuity_index: u8,
    pub repetition_index: u8,
    pub extension_field: Option<u16>,
    pub last_flag: bool,
    pub segment_num: Option<u16>,
    pub transport_id_flag: bool,
    pub length_indicator: u8,
    pub transport_id: Option<u16>,
    pub end_user_addr_field: Vec<u8>,
    #[debug("{} bytes", data_field.len())]
    pub data_field: Vec<u8>,
}

impl MscDataGroup {
    fn empty() -> Self {
        MscDataGroup {
            is_valid: false,
            extension_flag: false,
            segment_flag: false,
            user_access_flag: false,
            seg_type: 0,
            continuity_index: 0,
            repetition_index: 0,
            extension_field: None,
            last_flag: false,
            segment_num: None,
            transport_id_flag: false,
            length_indicator: 0,
            transport_id: None,
            end_user_addr_field: Vec::new(),
            data_field: Vec::new(),
        }
    }

    pub fn from_bytes(data: &[u8]) -> Self {
        let mut dg = Self::empty();

        if data.len() < 2 {
            return dg; // invalid: too short
        }

        let header = data[0];
        let crc_flag = header & 0x40 != 0;
        dg.extension_flag = header & 0x80 != 0;
        dg.segment_flag = header & 0x20 != 0;
        dg.user_access_flag = header & 0x10 != 0;
        dg.seg_type = header & 0x0F;

        dg.continuity_index = (data[1] >> 4) & 0x0F;
        dg.repetition_index = data[1] & 0x0F;

        // data group CRC covers header, session header and data field
        let end = if crc_flag {
            if data.len() < 4 {
                return dg;
            }
            let crc_stored = u16::from_be_bytes([data[data.len() - 2], data[data.len() - 1]]);
            if crc_stored != calc_crc16_ccitt(&data[..data.len() - 2]) {
                log::debug!("MscDataGroup: CRC mismatch - type {}", dg.seg_type);
                return dg;
            }
            data.len() - 2
        } else {
            data.len()
        };

        let data = &data[..end];
        let mut idx = 2;

        if dg.extension_flag {
            if data.len() < idx + 2 {
                return dg;
            }
            dg.extension_field = Some(u16::from_be_bytes([data[idx], data[idx + 1]]));
            idx += 2;
        }

        if dg.segment_flag {
            if data.len() < idx + 2 {
                return dg;
            }
            dg.last_flag = data[idx] & 0x80 != 0;
            dg.segment_num = Some(u16::from_be_bytes([data[idx] & 0x7F, data[idx + 1]]));
            idx += 2;
        }

        if dg.user_access_flag {
            if data.len() < idx + 1 {
                return dg;
            }
            let byte = data[idx];
            idx += 1;

            dg.transport_id_flag = byte & 0x10 != 0;
            dg.length_indicator = byte & 0x0F;

            if data.len() < idx + dg.length_indicator as usize {
                return dg;
            }

            if dg.transport_id_flag {
                if dg.length_indicator < 2 {
                    return dg;
                }
                dg.transport_id = Some(u16::from_be_bytes([data[idx], data[idx + 1]]));
                idx += 2;
            }

            let transport_id_len = if dg.transport_id_flag { 2 } else { 0 };
            let address_len = (dg.length_indicator as usize).saturating_sub(transport_id_len);

            dg.end_user_addr_field = data[idx..idx + address_len].to_vec();
            idx += address_len;
        }

        // at this point, idx is at the start of the data field
        dg.data_field = data[idx..].to_vec();
        dg.is_valid = true;
        dg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_crc(mut dg: Vec<u8>) -> Vec<u8> {
        let crc = calc_crc16_ccitt(&dg);
        dg.extend(crc.to_be_bytes());
        dg
    }

    #[test]
    fn parses_mot_body_data_group() {
        // CRC, segment and user access flags, type 4 - segment 3 (last), TransportId 0x1234
        let dg = MscDataGroup::from_bytes(&with_crc(vec![
            0x74, 0x00, 0x80, 0x03, 0x12, 0x12, 0x34, 0xAA, 0xBB,
        ]));
        assert!(dg.is_valid);
        assert_eq!(dg.seg_type, 4);
        assert!(dg.last_flag);
        assert_eq!(dg.segment_num, Some(3));
        assert_eq!(dg.transport_id, Some(0x1234));
        assert_eq!(dg.data_field, vec![0xAA, 0xBB]);
    }

    #[test]
    fn rejects_data_group_crc_errors() {
        let mut data = with_crc(vec![0x74, 0x00, 0x80, 0x03, 0x12, 0x12, 0x34, 0xAA]);
        data[7] ^= 0xFF;
        assert!(!MscDataGroup::from_bytes(&data).is_valid);
    }

    #[test]
    fn rejects_truncated_user_access_field() {
        // user access field announces 2 bytes, none present
        assert!(!MscDataGroup::from_bytes(&[0x34, 0x00, 0x80, 0x03, 0x12]).is_valid);
    }
}
