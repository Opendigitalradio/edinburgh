//! Identify an ensemble using OFDM and FIC, without constructing MSC decoders.

use num_complex::Complex;

use crate::dab::constants::FIC_SYMBOLS;
use crate::dab::ofdm::{decoder, processor::OfdmProcessor};
use crate::dab::receiver::DemodStats;

use super::fib::{ensemble_announcement, EnsembleInfo, CIF_COUNT_MODULO};
use super::handler::{process_fic_blocks, DecodedFib};

#[derive(Debug, Clone, serde::Serialize)]
pub struct EnsembleDetection {
    pub ensemble_id: u16,
    pub label: Option<String>,
    /// CRC success among all decoded FIBs during this block's probe.
    pub fic_crc_percent: f64,
}

struct Candidate {
    ensemble_id: u16,
    last_cif: u16,
    confirmations: u32,
}

#[derive(Default)]
pub struct EnsembleProbe {
    ofdm: OfdmProcessor,
    ensemble: EnsembleInfo,
    candidate: Option<Candidate>,
    stats: DemodStats,
}

impl EnsembleProbe {
    pub fn process(&mut self, samples: &[Complex<f32>]) {
        for frame in self.ofdm.process(samples) {
            if frame.starts_new_stream && self.stats.ofdm_frames > 0 {
                self.stats.resynchronizations += 1;
            }
            // OFDM still acquires a complete transmission frame, but only the
            // PRS and three FIC symbols need DQPSK/FEC decoding for discovery.
            if frame.symbols.len() < FIC_SYMBOLS + 1 {
                continue;
            }
            let soft = decoder::dqpsk_decode(&frame.symbols[..=FIC_SYMBOLS]);
            self.accept_frame(&process_fic_blocks(&soft));
        }
    }

    pub fn stats(&self) -> &DemodStats {
        &self.stats
    }

    pub fn has_candidate(&self) -> bool {
        self.candidate.is_some()
    }

    pub fn ready(&self) -> bool {
        self.confirmed()
            && self
                .ensemble
                .ensemble_label
                .as_ref()
                .is_some_and(|label| !label.is_empty())
    }

    pub fn detection(&self) -> Option<EnsembleDetection> {
        if !self.confirmed() {
            return None;
        }
        let candidate = self.candidate.as_ref()?;
        let total = self.stats.valid_fibs + self.stats.invalid_fibs;
        Some(EnsembleDetection {
            ensemble_id: candidate.ensemble_id,
            label: self
                .ensemble
                .ensemble_label
                .clone()
                .filter(|label| !label.is_empty()),
            fic_crc_percent: self.stats.valid_fibs as f64 / total as f64 * 100.0,
        })
    }

    fn confirmed(&self) -> bool {
        self.candidate.as_ref().is_some_and(|candidate| {
            candidate.confirmations >= 2 && self.ensemble.ensemble_id == Some(candidate.ensemble_id)
        }) && self.stats.valid_fibs >= 3
    }

    fn accept_frame(&mut self, blocks: &[DecodedFib]) {
        self.stats.ofdm_frames += 1;
        let valid = blocks.iter().filter(|fib| fib.crc_valid).count();
        self.stats.valid_fibs += valid as u64;
        self.stats.invalid_fibs += (blocks.len() - valid) as u64;
        if !blocks.is_empty() {
            self.ofdm
                .set_fic_decode_ratio((valid * 100 / blocks.len()) as u8);
        }

        let mut announcements = blocks
            .iter()
            .filter(|fib| fib.crc_valid)
            .filter_map(|fib| ensemble_announcement(&fib.bytes));
        if let Some(first) = announcements.next() {
            if announcements.any(|other| other.ensemble_id != first.ensemble_id) {
                // Ambiguous or corrupted identity: require fresh confirmation.
                self.candidate = None;
                self.ensemble = EnsembleInfo::new();
                return;
            }
            match self.candidate.as_mut() {
                Some(candidate) if candidate.ensemble_id == first.ensemble_id => {
                    let delta = (first.cif_count + CIF_COUNT_MODULO - candidate.last_cif)
                        % CIF_COUNT_MODULO;
                    if (1..=250).contains(&delta) {
                        candidate.confirmations += 1;
                    } else if delta != 0 {
                        candidate.confirmations = 1;
                    }
                    candidate.last_cif = first.cif_count;
                }
                _ => {
                    self.ensemble = EnsembleInfo::new();
                    self.ensemble.ensemble_id = Some(first.ensemble_id);
                    self.candidate = Some(Candidate {
                        ensemble_id: first.ensemble_id,
                        last_cif: first.cif_count,
                        confirmations: 1,
                    });
                }
            }
        }
        for fib in blocks.iter().filter(|fib| fib.crc_valid) {
            self.ensemble.parse_fib(&fib.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fib(kind: u8, data: &[u8]) -> DecodedFib {
        let mut bytes = [0xff; 32];
        bytes[0] = kind << 5 | data.len() as u8;
        bytes[1..=data.len()].copy_from_slice(data);
        // Tests supply decoded blocks; CRC computation is covered by the FIC
        // handler's independent soft-bit fixture and recorded-IQ regression.
        DecodedFib {
            bytes,
            crc_valid: true,
        }
    }

    fn announcement(id: u16, count: u16) -> DecodedFib {
        fib(
            0,
            &[
                0,
                (id >> 8) as u8,
                id as u8,
                (count / 250) as u8,
                (count % 250) as u8,
            ],
        )
    }

    fn label(id: u16, text: &str) -> DecodedFib {
        let mut data = [b' '; 19];
        data[..3].copy_from_slice(&[0, (id >> 8) as u8, id as u8]);
        data[3..3 + text.len()].copy_from_slice(text.as_bytes());
        fib(1, &data)
    }

    #[test]
    fn requires_consistent_identity_in_distinct_frames_with_advancing_counters() {
        let mut probe = EnsembleProbe::default();
        let first = announcement(0x4001, 4996);
        probe.accept_frame(&[first, first, label(0x4001, "SRG SSR D01")]);
        assert!(probe.has_candidate());
        assert!(probe.detection().is_none());
        probe.accept_frame(&[first]);
        assert!(
            probe.detection().is_none(),
            "repeated counter did not advance"
        );
        probe.accept_frame(&[announcement(0x4001, 0)]);
        let detected = probe.detection().unwrap();
        assert_eq!(detected.ensemble_id, 0x4001);
        assert_eq!(detected.label.as_deref(), Some("SRG SSR D01"));
        assert!(probe.ready());
        assert_eq!(probe.stats.emitted_cifs, 0, "probe must not decode MSC");
    }

    #[test]
    fn ignores_invalid_fibs_and_can_return_a_confirmed_ensemble_without_a_label() {
        let mut probe = EnsembleProbe::default();
        let mut invalid = announcement(0x4001, 0);
        invalid.crc_valid = false;
        probe.accept_frame(&[invalid]);
        assert!(!probe.has_candidate());
        probe.accept_frame(&[announcement(0x4001, 4), label(0x5555, "Wrong ensemble")]);
        probe.accept_frame(&[announcement(0x4001, 8)]);
        let detected = probe.detection().unwrap();
        assert!(detected.label.is_none());
        assert_eq!(detected.fic_crc_percent, 75.0);
        assert!(!probe.ready());
    }

    #[test]
    fn different_or_ambiguous_identities_cannot_reuse_a_previous_confirmation_or_label() {
        let mut probe = EnsembleProbe::default();
        probe.accept_frame(&[announcement(1, 0), label(1, "First")]);
        probe.accept_frame(&[announcement(1, 4)]);
        assert!(probe.ready());
        probe.accept_frame(&[announcement(2, 8)]);
        assert!(probe.detection().is_none());
        probe.accept_frame(&[announcement(2, 12)]);
        assert_eq!(probe.detection().unwrap().label, None);
        probe.accept_frame(&[announcement(1, 16), announcement(2, 16)]);
        assert!(!probe.has_candidate());
    }

    #[test]
    fn conflicting_metadata_cannot_attach_another_ensembles_label_to_a_confirmed_id() {
        let mut probe = EnsembleProbe::default();
        probe.accept_frame(&[announcement(1, 0), label(1, "First")]);
        probe.accept_frame(&[announcement(1, 4)]);
        assert!(probe.ready());
        let mut reserved = announcement(2, 8);
        reserved.bytes[1] |= 0x20; // reserved P/D flag for FIG 0/0
        probe.accept_frame(&[reserved, label(2, "Second")]);
        assert!(probe.detection().is_none());
    }

    #[test]
    fn noise_and_silence_do_not_confirm_an_ensemble() {
        use crate::dab::constants::T_F;
        let mut probe = EnsembleProbe::default();
        probe.process(&vec![Complex::new(0.0, 0.0); T_F * 4]);
        assert!(probe.detection().is_none());
        let mut state = 0x12345678u32;
        let mut component = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            ((state & 255) as f32 - 127.5) / 128.0
        };
        let noise: Vec<_> = (0..T_F * 4)
            .map(|_| Complex::new(component(), component()))
            .collect();
        let mut probe = EnsembleProbe::default();
        for chunk in noise.chunks(8192) {
            probe.process(chunk);
        }
        assert!(probe.detection().is_none());
    }

    #[test]
    fn backward_counters_require_new_confirmation() {
        let mut probe = EnsembleProbe::default();
        probe.accept_frame(&[announcement(1, 20), label(1, "Mux")]);
        probe.accept_frame(&[announcement(1, 24)]);
        assert!(probe.ready());
        probe.accept_frame(&[announcement(1, 12)]);
        assert!(probe.detection().is_none());
    }
}
