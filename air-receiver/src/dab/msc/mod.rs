//! MSC (Main Service Channel) decoder.
//!
//! The MSC carries the actual audio/data content. In DAB Mode I:
//! - OFDM data symbols 4..=75 (DQPSK output indices 3..75) carry MSC data
//! - 72 MSC symbols are grouped into 4 CIFs of 18 symbols each
//! - Each CIF contains 55,296 soft bits (864 CUs × 64 bits/CU)
//! - Each OFDM symbol carries 3072 soft bits (2 × 1536 carriers)
//!
//! Pipeline per subchannel:
//! 1. Receive a complete CIF of 55,296 soft bits from the ensemble receiver
//! 2. Subchannel extraction: start_addr * 64 .. (start_addr + sub_size) * 64
//! 3. Time de-interleaving: 16-deep buffer with fixed permutation
//! 4. FEC: depuncture → Viterbi → energy dispersal → decoded bytes
//!
//! Reference: ETSI EN 300 401 §11, §12, welle.io src/backend/msc-handler.cpp

use crate::dab::constants;
use crate::dab::fec::{eep, energy_dispersal, uep, viterbi};
use crate::dab::fic::fib::SubchannelInfo;
use tracing::debug;

/// Number of MSC OFDM symbols per CIF.
const MSC_SYMBOLS_PER_CIF: usize = 18;

/// Soft bits per OFDM symbol (2 × K carriers, planar I/Q).
const SOFT_BITS_PER_SYMBOL: usize = 2 * constants::K; // 3072

/// Soft bits per CIF (18 × 3072 = 55,296).
const SOFT_BITS_PER_CIF: usize = MSC_SYMBOLS_PER_CIF * SOFT_BITS_PER_SYMBOL;

/// Time de-interleaving depth (16 CIFs).
pub(crate) const DEINTERLEAVE_DEPTH: usize = 16;

/// Time de-interleaving permutation map.
/// For soft bit index i, the delay is DEINTERLEAVE_MAP[i % 16] CIFs.
/// Reference: ETSI EN 300 401 §12, welle.io src/backend/msc-handler.cpp
const DEINTERLEAVE_MAP: [usize; 16] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];

#[derive(Debug, Clone, Copy)]
enum ProtectionParams {
    Eep(eep::EepParams),
    Uep(uep::UepProfile),
}

/// MSC handler for a single subchannel.
///
/// Extracts the target subchannel from each complete CIF,
/// applies time de-interleaving, and runs the FEC pipeline.
pub struct MscHandler {
    /// Subchannel parameters.
    subch: SubchannelInfo,

    /// Protection-specific depuncturing parameters.
    protection: ProtectionParams,

    /// Time de-interleaving buffer: circular buffer of subchannel extractions.
    /// Matches welle.io's `interleaveData[16][fragmentSize]` ring buffer.
    deinterleave_buf: Vec<Vec<i8>>,

    /// Ring buffer write index (0..15), matching welle.io's interleaverIndex.
    interleaver_index: usize,

    /// Total CIFs received (used for warmup counting).
    cif_count: usize,

    /// Number of decoded frames output so far.
    pub frames_decoded: usize,
}

impl MscHandler {
    /// Create a new MSC handler for the given subchannel.
    ///
    /// Returns None if protection parameters cannot be determined or do not
    /// match the signalled subchannel size.
    pub fn new(subch: &SubchannelInfo) -> Option<Self> {
        if subch.bitrate == 0
            || subch.sub_size == 0
            || usize::from(subch.start_addr) + usize::from(subch.sub_size) > 864
        {
            return None;
        }
        let actual_size = subch.sub_size as usize * constants::CU_SIZE;
        let protection = if subch.is_eep {
            let params = eep::eep_params(subch.bitrate, subch.protection_level, subch.eep_option)?;
            let expected = eep::msc_punctured_size(&params);
            if expected != actual_size {
                debug!(expected, actual_size, "EEP punctured size mismatch");
                return None;
            }
            ProtectionParams::Eep(params)
        } else {
            let profile = uep::profile(subch.bitrate, subch.protection_level)?;
            let expected = uep::punctured_size(&profile);
            // Some standardized UEP rows leave 4 or 8 padding bits in the
            // capacity-unit allocation; the depuncturer consumes only profile
            // bits and ignores that trailing padding.
            if expected > actual_size || actual_size - expected > 8 {
                debug!(
                    expected,
                    actual_size, "UEP punctured size mismatch beyond allowed padding"
                );
                return None;
            }
            ProtectionParams::Uep(profile)
        };

        let subch_size = actual_size;

        Some(Self {
            subch: subch.clone(),
            protection,
            deinterleave_buf: vec![vec![0i8; subch_size]; DEINTERLEAVE_DEPTH],
            interleaver_index: 0,
            cif_count: 0,
            frames_decoded: 0,
        })
    }

    /// Decode one complete CIF, assembled once by the ensemble receiver.
    pub fn feed_cif(&mut self, soft_bits: &[i8]) -> Option<Vec<u8>> {
        if soft_bits.len() != SOFT_BITS_PER_CIF {
            return None;
        }
        // Extract subchannel soft bits from the CIF.
        let start = self.subch.start_addr as usize * constants::CU_SIZE;
        let size = self.subch.sub_size as usize * constants::CU_SIZE;
        let end = start + size;

        if end > SOFT_BITS_PER_CIF {
            debug!(
                "Subchannel extends beyond CIF: {} > {}",
                end, SOFT_BITS_PER_CIF
            );
            return None;
        }

        let subch_bits = &soft_bits[start..end];
        let deinterleaved = self.deinterleave(subch_bits)?;

        // FEC pipeline: protection-specific depuncture → Viterbi → energy dispersal
        let is_uep = matches!(self.protection, ProtectionParams::Uep(_));
        let depunctured = match &self.protection {
            ProtectionParams::Eep(params) => eep::depuncture_msc(&deinterleaved, params),
            ProtectionParams::Uep(profile) => uep::depuncture(&deinterleaved, profile),
        };

        // Every MSC block has six zero termination bits. Trace back from the
        // known final state for both EEP and UEP.
        let (decoded_bits, metric) = viterbi::viterbi_decode_state0(&depunctured);

        // Log Viterbi metric for signal quality monitoring
        if self.frames_decoded < 3 {
            let achievable: i32 = depunctured.iter().map(|&x| (x as i32).abs()).sum();
            let pct = if achievable > 0 {
                metric as f64 / achievable as f64 * 100.0
            } else {
                0.0
            };
            debug!(is_uep, metric, achievable, pct, "MSC Viterbi metric");
        }

        // Truncate to 24 * bitrate bits, discarding the 6 tail bits.
        // welle.io: outSize = 24 * bitRate, chainback only traces back outSize bits.
        let out_size = 24 * self.subch.bitrate as usize;

        if decoded_bits.len() < out_size {
            debug!(
                "Viterbi output too short: {} < {}",
                decoded_bits.len(),
                out_size
            );
            return None;
        }

        // Energy dispersal (only on the data bits, not tail)
        let mut bits = decoded_bits[..out_size].to_vec();
        energy_dispersal::energy_dispersal(&mut bits);

        // Pack bits into bytes
        let n_bytes = bits.len() / 8;
        let mut bytes = vec![0u8; n_bytes];
        for (byte_idx, byte) in bytes.iter_mut().enumerate() {
            for bit_idx in 0..8 {
                if bits[byte_idx * 8 + bit_idx] != 0 {
                    *byte |= 1 << (7 - bit_idx);
                }
            }
        }

        self.frames_decoded += 1;

        // Debug: log first few bytes of decoded frame to verify data integrity
        if self.frames_decoded <= 3 {
            debug!(
                "MSC decoded frame {}: {} bytes, first 16: {:02X?}",
                self.frames_decoded,
                bytes.len(),
                &bytes[..16.min(bytes.len())]
            );
        }

        Some(bytes)
    }

    fn deinterleave(&mut self, bits: &[i8]) -> Option<Vec<i8>> {
        let index = self.interleaver_index;
        let mut output = vec![0; bits.len()];
        for (i, &bit) in bits.iter().enumerate() {
            let source = (index + DEINTERLEAVE_MAP[i % 16]) % DEINTERLEAVE_DEPTH;
            output[i] = self.deinterleave_buf[source][i];
            self.deinterleave_buf[index][i] = bit;
        }
        self.interleaver_index = (index + 1) % DEINTERLEAVE_DEPTH;
        self.cif_count += 1;
        (self.cif_count > DEINTERLEAVE_DEPTH).then_some(output)
    }

    /// Discard time-interleaver history after a gap or configuration change.
    pub fn reset(&mut self) {
        self.interleaver_index = 0;
        self.cif_count = 0;
        self.frames_decoded = 0;
        for buf in &mut self.deinterleave_buf {
            buf.fill(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SubchannelInfo {
        SubchannelInfo {
            id: 1,
            start_addr: 0,
            sub_size: 48,
            protection_level: 2,
            is_eep: true,
            bitrate: 64,
            ..Default::default()
        }
    }

    #[test]
    fn restores_transmitter_cif_order_after_sixteen_cifs_and_on_reset() {
        let mut handler = MscHandler::new(&config()).unwrap();
        for t in 0..32i8 {
            // Transmitter delay for bit i is the interleave-map value.
            let bits: Vec<_> = (0..48 * 64)
                .map(|i| t - DEINTERLEAVE_MAP[i % 16] as i8)
                .collect();
            let output = handler.deinterleave(&bits);
            if t < 16 {
                assert!(output.is_none());
            } else {
                assert!(output.unwrap().iter().all(|&bit| bit == t - 16));
            }
        }
        handler.reset();
        assert!(handler.deinterleave(&[0; 48 * 64]).is_none());
    }

    #[test]
    fn accepts_bbc_uep_and_rejects_invalid_subchannel_extents() {
        let mut subchannel = config();
        subchannel.is_eep = false;
        subchannel.bitrate = 128;
        subchannel.protection_level = 3;
        subchannel.uep_table_index = Some(35);
        subchannel.sub_size = 96;
        assert!(MscHandler::new(&subchannel).is_some());
        subchannel.start_addr = 800;
        assert!(MscHandler::new(&subchannel).is_none());
        subchannel.start_addr = 0;
        subchannel.sub_size = 0;
        assert!(MscHandler::new(&subchannel).is_none());
    }
}
