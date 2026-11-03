//! Orchestrates Mode I demodulation and pairs delayed MSC with its original FIC.

use std::collections::{BTreeMap, VecDeque};

use num_complex::Complex;
use tracing::{debug, info, warn};

use super::constants::{CIFS_PER_FRAME, FIC_SYMBOLS};
use super::fic::{
    fib::{fic_cif_count, EnsembleInfo, SubchannelInfo, CIF_COUNT_MODULO},
    handler::{self, DecodedFib},
};
use super::msc::{MscHandler, DEINTERLEAVE_DEPTH};
use super::ofdm::{decoder, processor::OfdmProcessor};

#[derive(Debug, Clone)]
pub struct MscSubchannel {
    pub id: u8,
    pub start_address: u16,
    pub tpl: u8,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct DabCif {
    pub cif_count: u16,
    /// The original three FIB slots, including CRC-invalid FIBs.
    pub fic: [u8; 96],
    pub subchannels: Vec<MscSubchannel>,
}

#[derive(Debug, Default)]
pub struct DemodStats {
    pub ofdm_frames: u64,
    pub valid_fibs: u64,
    pub invalid_fibs: u64,
    pub emitted_cifs: u64,
    pub resynchronizations: u64,
}

struct ActiveSubchannel {
    config: SubchannelInfo,
    handler: MscHandler,
}

#[derive(Default)]
pub struct DabReceiver {
    ofdm: OfdmProcessor,
    ensemble: EnsembleInfo,
    configured: BTreeMap<u8, SubchannelInfo>,
    msc: BTreeMap<u8, ActiveSubchannel>,
    fic_queue: VecDeque<(u16, [u8; 96])>,
    next_cif_count: Option<u16>,
    counter_locked: bool,
    stats: DemodStats,
}

impl DabReceiver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ensemble(&self) -> &EnsembleInfo {
        &self.ensemble
    }

    pub fn stats(&self) -> &DemodStats {
        &self.stats
    }

    pub fn process(&mut self, samples: &[Complex<f32>]) -> Vec<DabCif> {
        let mut cifs = Vec::new();
        for frame in self.ofdm.process(samples) {
            if frame.starts_new_stream {
                if self.stats.ofdm_frames > 0 {
                    self.stats.resynchronizations += 1;
                    if self.stats.emitted_cifs > 0 {
                        warn!("OFDM reacquired; discarding old ensemble and interleaver history");
                    } else {
                        debug!("OFDM reacquired during initial synchronization");
                    }
                } else {
                    info!("OFDM synchronized");
                }
                self.ensemble = EnsembleInfo::new();
                self.configured.clear();
                self.msc.clear();
                self.fic_queue.clear();
                self.next_cif_count = None;
                self.counter_locked = false;
            }
            self.stats.ofdm_frames += 1;
            let soft_symbols = decoder::dqpsk_decode(&frame.symbols);
            if soft_symbols.len() != FIC_SYMBOLS + 72 {
                continue;
            }
            let fibs = handler::process_fic_blocks(&soft_symbols[..FIC_SYMBOLS]);
            if fibs.len() != CIFS_PER_FRAME * 3 {
                continue;
            }
            let valid = fibs.iter().filter(|fib| fib.crc_valid).count();
            self.stats.valid_fibs += valid as u64;
            self.stats.invalid_fibs += (fibs.len() - valid) as u64;
            self.ofdm
                .set_fic_decode_ratio((valid * 100 / fibs.len()) as u8);

            for (blocks, symbols) in fibs
                .as_chunks::<3>()
                .0
                .iter()
                .zip(soft_symbols[FIC_SYMBOLS..].as_chunks::<18>().0)
            {
                // Assemble once for the whole ensemble, not once per subchannel.
                let soft_cif: Vec<i8> = symbols.iter().flatten().copied().collect();
                if let Some(cif) = self.process_cif(blocks, &soft_cif) {
                    cifs.push(cif);
                }
            }
        }
        cifs
    }

    fn process_cif(&mut self, blocks: &[DecodedFib], soft_cif: &[i8]) -> Option<DabCif> {
        let observed = blocks
            .iter()
            .filter(|fib| fib.crc_valid)
            .find_map(|fib| fic_cif_count(&fib.bytes));
        let count = observed.or(self.next_cif_count).unwrap_or(0);
        if let (Some(observed), Some(expected)) = (observed, self.next_cif_count) {
            if observed != expected {
                if self.counter_locked {
                    warn!(
                        expected,
                        observed, "CIF discontinuity; resetting time deinterleavers"
                    );
                } else {
                    debug!(observed, "Acquired broadcast CIF counter");
                }
                self.reset_transport();
            }
        }
        self.next_cif_count = Some((count + 1) % CIF_COUNT_MODULO);
        if observed.is_some() && !self.counter_locked {
            // Initial synthetic counters do not represent elapsed RF time.
            self.ensemble.cif_count = None;
            self.counter_locked = true;
        }

        self.ensemble.advance_to(count);
        for fib in blocks.iter().filter(|fib| fib.crc_valid) {
            self.ensemble.parse_fib(&fib.bytes);
        }
        // A change may be announced for the CIF currently being decoded.
        self.ensemble.advance_to(count);
        self.refresh_subchannels();

        self.fic_queue.push_back((count, pack_fic_group(blocks)));
        let mut subchannels = Vec::with_capacity(self.msc.len());
        for active in self.msc.values_mut() {
            if let Some(data) = active.handler.feed_cif(soft_cif) {
                subchannels.push(MscSubchannel {
                    id: active.config.id,
                    start_address: active.config.start_addr,
                    tpl: active.config.tpl(),
                    data,
                });
            }
        }

        // Even if a subchannel is unsupported, retain at most 16 FIC groups.
        // Each current MSC input can yield data for the CIF 16 inputs earlier.
        let (cif_count, fic) = if self.fic_queue.len() > DEINTERLEAVE_DEPTH {
            self.fic_queue.pop_front()?
        } else {
            return None;
        };
        if self.msc.is_empty() || subchannels.len() != self.configured.len() {
            return None;
        }
        self.stats.emitted_cifs += 1;
        Some(DabCif {
            cif_count,
            fic,
            subchannels,
        })
    }

    fn reset_transport(&mut self) {
        self.fic_queue.clear();
        for active in self.msc.values_mut() {
            active.handler.reset();
        }
    }

    fn refresh_subchannels(&mut self) {
        if self.configured == self.ensemble.subchannels {
            return;
        }
        self.configured = self.ensemble.subchannels.clone();
        self.fic_queue.clear();
        self.msc.clear();
        // Restart every handler together. Keeping a ready handler while clearing
        // its FIC delay would pair old MSC payload with a newer FIC configuration.
        for config in self.configured.values() {
            match MscHandler::new(config) {
                Some(handler) => {
                    debug!(
                        id = config.id,
                        bitrate = config.bitrate,
                        "Configured MSC subchannel"
                    );
                    self.msc.insert(
                        config.id,
                        ActiveSubchannel {
                            config: config.clone(),
                            handler,
                        },
                    );
                }
                None => warn!(
                    ?config,
                    "Unsupported subchannel configuration; suspending complete-ensemble output"
                ),
            }
        }
        info!(
            subchannels = self.configured.len(),
            "MSC configuration changed; warming up deinterleavers"
        );
    }
}

fn pack_fic_group(blocks: &[DecodedFib]) -> [u8; 96] {
    let mut fic = [0xff; 96];
    for (slot, block) in fic.as_chunks_mut::<32>().0.iter_mut().zip(blocks) {
        *slot = block.bytes;
    }
    fic
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receiver() -> DabReceiver {
        let mut receiver = DabReceiver::new();
        let mut config = [0xff; 32];
        config[..6].copy_from_slice(&[5, 1, 4, 0, 0x88, 48]);
        receiver.ensemble.parse_fib(&config);
        receiver
    }

    fn fibs(count: Option<u16>) -> [DecodedFib; 3] {
        let mut fibs = [DecodedFib {
            bytes: [0xff; 32],
            crc_valid: false,
        }; 3];
        if let Some(count) = count {
            fibs[0].bytes[..6].copy_from_slice(&[
                5,
                0,
                0x40,
                1,
                (count / 250) as u8,
                (count % 250) as u8,
            ]);
            fibs[0].crc_valid = true;
        }
        fibs
    }

    #[test]
    fn advances_counter_when_fig_zero_zero_is_missing_and_wraps_without_reset() {
        let mut receiver = receiver();
        let soft = [0; 55296];
        for i in 0..20 {
            let observed = if i == 0 { Some(4996) } else { None };
            let cif = receiver.process_cif(&fibs(observed), &soft);
            if i < 16 {
                assert!(cif.is_none());
            } else {
                assert_eq!(cif.unwrap().cif_count, (4996 + i - 16) % 5000);
            }
        }
        assert_eq!(receiver.next_cif_count, Some(16));
        assert_eq!(receiver.fic_queue.len(), 16);
    }

    #[test]
    fn discontinuity_and_configuration_removal_restart_fic_and_msc_together() {
        let mut receiver = receiver();
        let soft = [0; 55296];
        for count in 0..18 {
            receiver.process_cif(&fibs(Some(count)), &soft);
        }
        assert!(receiver.process_cif(&fibs(Some(50)), &soft).is_none());
        assert_eq!(receiver.fic_queue.len(), 1);
        receiver.ensemble.subchannels.clear();
        assert!(receiver.process_cif(&fibs(Some(51)), &soft).is_none());
        assert!(receiver.msc.is_empty());
        assert_eq!(receiver.fic_queue.len(), 1);
    }

    #[test]
    fn bounds_fic_delay_and_reports_no_partial_ensemble_for_unsupported_configuration() {
        let mut receiver = receiver();
        receiver
            .ensemble
            .subchannels
            .get_mut(&1)
            .unwrap()
            .eep_option = 7;
        let soft = [0; 55296];
        for count in 0..64 {
            assert!(receiver.process_cif(&fibs(Some(count)), &soft).is_none());
        }
        assert!(receiver.msc.is_empty());
        assert_eq!(receiver.fic_queue.len(), 16);
    }
}
