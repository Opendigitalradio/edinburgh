// MSC packet mode - network level (ETSI EN 300 401 clause 5.3.2)
//
// A packet mode sub-channel carries a sequence of 24/48/72/96 byte packets. Packets with the
// same address form data groups, delimited by the First/Last flags. FEC packets (address 1022,
// clause 5.3.5) and padding packets (address 0) are skipped - over EDI there is nothing to correct.

use std::collections::HashMap;

use crate::utils::calc_crc16_ccitt;

pub const PADDING_ADDRESS: u16 = 0;
pub const FEC_ADDRESS: u16 = 1022;

// limit for a single data group (8191 byte data field + headers)
const MAX_DATA_GROUP_SIZE: usize = 8 * 1024 + 32;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PacketStats {
    pub packets: u64,
    pub crc_errors: u64,
    pub continuity_errors: u64,
    pub data_groups: u64,
}

#[derive(Debug)]
struct Assembly {
    continuity_index: u8,
    data: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct PacketDecoder {
    assemblies: HashMap<u16, Assembly>,
    pub stats: PacketStats,
}

impl PacketDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    // feed the data of one logical frame of the sub-channel.
    // returns the completed data groups as (packet address, data group bytes).
    pub fn feed(&mut self, data: &[u8]) -> Vec<(u16, Vec<u8>)> {
        let mut data_groups = Vec::new();
        let mut offset = 0;

        while offset + 3 <= data.len() {
            let len = 24 * (((data[offset] >> 6) as usize) + 1);
            if offset + len > data.len() {
                log::debug!("PacketDecoder: truncated packet ({} bytes)", len);
                break;
            }
            let packet = &data[offset..offset + len];
            offset += len;

            let address = ((packet[0] as u16 & 0x03) << 8) | packet[1] as u16;
            if address == PADDING_ADDRESS || address == FEC_ADDRESS {
                continue;
            }

            self.stats.packets += 1;

            let crc_stored = u16::from_be_bytes([packet[len - 2], packet[len - 1]]);
            if crc_stored != calc_crc16_ccitt(&packet[..len - 2]) {
                self.stats.crc_errors += 1;
                self.assemblies.remove(&address);
                continue;
            }

            let continuity_index = (packet[0] >> 4) & 0x03;
            let first = packet[0] & 0x08 != 0;
            let last = packet[0] & 0x04 != 0;
            let command = packet[2] & 0x80 != 0;
            let useful_len = (packet[2] & 0x7F) as usize;

            if command || useful_len > len - 5 {
                continue;
            }

            let useful = &packet[3..3 + useful_len];

            if first {
                self.assemblies.insert(
                    address,
                    Assembly {
                        continuity_index,
                        data: useful.to_vec(),
                    },
                );
            } else {
                let Some(assembly) = self.assemblies.get_mut(&address) else {
                    // joined in the middle of a data group
                    continue;
                };

                if continuity_index != (assembly.continuity_index + 1) % 4 {
                    self.stats.continuity_errors += 1;
                    self.assemblies.remove(&address);
                    continue;
                }

                assembly.continuity_index = continuity_index;
                assembly.data.extend_from_slice(useful);

                if assembly.data.len() > MAX_DATA_GROUP_SIZE {
                    self.assemblies.remove(&address);
                    continue;
                }
            }

            if last {
                if let Some(assembly) = self.assemblies.remove(&address) {
                    self.stats.data_groups += 1;
                    data_groups.push((address, assembly.data));
                }
            }
        }

        data_groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(address: u16, ci: u8, first: bool, last: bool, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 24];
        p[0] = (ci << 4)
            | if first { 0x08 } else { 0 }
            | if last { 0x04 } else { 0 }
            | (address >> 8) as u8;
        p[1] = address as u8;
        p[2] = payload.len() as u8;
        p[3..3 + payload.len()].copy_from_slice(payload);
        let crc = calc_crc16_ccitt(&p[..22]);
        p[22..].copy_from_slice(&crc.to_be_bytes());
        p
    }

    fn fec_packet(counter: u8) -> Vec<u8> {
        let mut p = vec![0xAAu8; 24];
        p[0] = (counter << 2) | 0x03;
        p[1] = 0xFE;
        p
    }

    #[test]
    fn reassembles_data_group_and_skips_fec_packets() {
        let mut d = PacketDecoder::new();
        let mut frame = packet(1, 0, true, false, b"hello ");
        frame.extend(fec_packet(0));
        frame.extend(packet(0, 0, false, false, b""));
        frame.extend(packet(1, 1, false, true, b"world"));

        let dgs = d.feed(&frame);
        assert_eq!(dgs, vec![(1, b"hello world".to_vec())]);
        assert_eq!(d.stats.crc_errors, 0);
    }

    #[test]
    fn drops_data_group_on_continuity_error() {
        let mut d = PacketDecoder::new();
        let mut frame = packet(1, 0, true, false, b"a");
        frame.extend(packet(1, 2, false, true, b"b"));

        assert!(d.feed(&frame).is_empty());
        assert_eq!(d.stats.continuity_errors, 1);
    }

    #[test]
    fn drops_packets_with_crc_errors() {
        let mut d = PacketDecoder::new();
        let mut p = packet(1, 0, true, true, b"x");
        p[5] ^= 0xFF;
        assert!(d.feed(&p).is_empty());
        assert_eq!(d.stats.crc_errors, 1);
    }

    #[test]
    fn keeps_addresses_apart() {
        let mut d = PacketDecoder::new();
        let mut frame = packet(1, 0, true, false, b"a1");
        frame.extend(packet(2, 0, true, true, b"b"));
        frame.extend(packet(1, 1, false, true, b"a2"));

        assert_eq!(
            d.feed(&frame),
            vec![(2, b"b".to_vec()), (1, b"a1a2".to_vec())]
        );
    }
}
