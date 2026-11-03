//! Converts RTL-SDR complex samples into the four CIFs in each Mode I frame.

use std::collections::{HashMap, VecDeque};

use num_complex::Complex;

use super::constants::{CIFS_PER_FRAME, FIC_SYMBOLS};
use super::fic::{
    fib::{EnsembleInfo, SubchannelInfo},
    handler::{self, DecodedFib},
};
use super::msc::MscHandler;
use super::ofdm::{decoder, processor::OfdmProcessor};

#[derive(Debug, Clone)]
pub struct MscSubchannel {
    pub id: u8,
    pub start_address: u16,
    pub tpl: u8,
    pub bitrate: u16,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct DabCif {
    /// CIF count modulo 5000, derived from FIG 0/0 when available.
    pub cif_count: u16,
    /// Three FIBs carried alongside this 24 ms CIF.
    pub fic: [u8; 96],
    /// Present once every subchannel has completed its time-deinterleaver warmup.
    pub subchannels: Vec<MscSubchannel>,
}

#[derive(Debug, Default)]
pub struct DemodStats {
    pub ofdm_frames: u64,
    pub valid_fibs: u64,
    pub emitted_cifs: u64,
}

struct ActiveSubchannel {
    config: SubchannelInfo,
    handler: MscHandler,
}

pub struct DabReceiver {
    ofdm: OfdmProcessor,
    ensemble: EnsembleInfo,
    msc: HashMap<u8, ActiveSubchannel>,
    fic_queue: VecDeque<(u16, [u8; 96])>,
    cif_count: u16,
    stats: DemodStats,
}

impl DabReceiver {
    pub fn new() -> Self {
        Self {
            ofdm: OfdmProcessor::new(),
            ensemble: EnsembleInfo::new(),
            msc: HashMap::new(),
            fic_queue: VecDeque::with_capacity(64),
            cif_count: 0,
            stats: DemodStats::default(),
        }
    }

    pub fn ensemble(&self) -> &EnsembleInfo {
        &self.ensemble
    }

    pub fn stats(&self) -> &DemodStats {
        &self.stats
    }

    /// Process one or more IQ chunks. The first output arrives after OFDM
    /// synchronization and the MSC time-deinterleavers have warmed up.
    pub fn process(&mut self, samples: &[Complex<f32>]) -> Vec<DabCif> {
        let mut cifs = Vec::new();
        for frame in self.ofdm.process(samples) {
            self.stats.ofdm_frames += 1;
            let soft_symbols = decoder::dqpsk_decode(&frame.symbols);
            if soft_symbols.len() < FIC_SYMBOLS + 72 {
                continue;
            }

            let fic_blocks = handler::process_fic_blocks(&soft_symbols[..FIC_SYMBOLS]);
            self.ofdm.set_fic_decode_ratio(
                ((fic_blocks.iter().filter(|fib| fib.crc_valid).count() as f32 / 12.0) * 100.0)
                    .round() as u8,
            );
            self.update_ensemble(&fic_blocks);
            if self.refresh_subchannels() {
                self.fic_queue.clear();
            }

            if fic_blocks.len() < 12 {
                continue;
            }

            let cif_base = self.ensemble.cif_count.unwrap_or(self.cif_count);
            for idx in 0..CIFS_PER_FRAME {
                self.fic_queue.push_back((
                    (cif_base + idx as u16) % 5000,
                    pack_fic_group(&fic_blocks[idx * 3..idx * 3 + 3]),
                ));
            }

            let mut frame_msc: Vec<Vec<MscSubchannel>> = (0..CIFS_PER_FRAME)
                .map(|_| Vec::with_capacity(self.msc.len()))
                .collect();

            let msc_symbols = &soft_symbols[FIC_SYMBOLS..FIC_SYMBOLS + 72];
            let mut all_ready =
                !self.msc.is_empty() && self.msc.len() == self.ensemble.subchannels.len();
            for active in self.msc.values_mut() {
                let mut cif_index = 0;
                for symbol in msc_symbols {
                    if let Some(data) = active.handler.feed_symbol(symbol) {
                        if cif_index >= CIFS_PER_FRAME {
                            break;
                        }
                        frame_msc[cif_index].push(MscSubchannel {
                            id: active.config.id,
                            start_address: active.config.start_addr,
                            tpl: tpl(&active.config),
                            bitrate: active.config.bitrate,
                            data,
                        });
                        cif_index += 1;
                    }
                }
                all_ready &= cif_index == CIFS_PER_FRAME;
            }

            if all_ready && self.fic_queue.len() >= CIFS_PER_FRAME {
                for (cif_index, (cif_count, fic)) in
                    self.fic_queue.drain(..CIFS_PER_FRAME).enumerate()
                {
                    let mut subchannels = std::mem::take(&mut frame_msc[cif_index]);
                    subchannels.sort_by_key(|subch| subch.id);
                    cifs.push(DabCif {
                        cif_count,
                        fic,
                        subchannels,
                    });
                    self.stats.emitted_cifs += 1;
                }
            }
            self.cif_count = (cif_base + CIFS_PER_FRAME as u16) % 5000;
        }
        cifs
    }

    fn update_ensemble(&mut self, fibs: &[DecodedFib]) {
        for fib in fibs.iter().filter(|fib| fib.crc_valid) {
            self.stats.valid_fibs += 1;
            self.ensemble.parse_fib(&fib.bytes);
        }
    }

    fn refresh_subchannels(&mut self) -> bool {
        let mut changed = false;
        self.msc.retain(|id, _| {
            let keep = self.ensemble.subchannels.contains_key(id);
            changed |= !keep;
            keep
        });
        for config in self.ensemble.subchannels.values() {
            let unchanged = self
                .msc
                .get(&config.id)
                .is_some_and(|active| same_config(&active.config, config));
            if unchanged {
                continue;
            }
            self.msc.remove(&config.id);
            changed = true;
            if let Some(handler) = MscHandler::new(config) {
                self.msc.insert(
                    config.id,
                    ActiveSubchannel {
                        config: config.clone(),
                        handler,
                    },
                );
            }
        }
        changed
    }
}

fn pack_fic_group(blocks: &[DecodedFib]) -> [u8; 96] {
    let mut fic = [0xff; 96];
    for (idx, block) in blocks.iter().take(3).enumerate() {
        fic[idx * 32..(idx + 1) * 32].copy_from_slice(&block.bytes);
    }
    fic
}

fn tpl(config: &SubchannelInfo) -> u8 {
    if config.is_eep {
        0x20 | (config.protection_level & 0x07)
    } else {
        0x10 | (config.protection_level.saturating_sub(1) & 0x07)
    }
}

fn same_config(a: &SubchannelInfo, b: &SubchannelInfo) -> bool {
    a.id == b.id
        && a.start_addr == b.start_addr
        && a.sub_size == b.sub_size
        && a.protection_level == b.protection_level
        && a.is_eep == b.is_eep
        && a.eep_option == b.eep_option
        && a.bitrate == b.bitrate
}
