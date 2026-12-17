pub mod bus;
pub mod datagroup;
mod ensemble;
mod ews;
mod fic;
pub mod fic_stats;
mod following;
mod frame;
pub mod mot;
pub mod msc;
pub mod packet;
pub mod pad;
pub mod spi;
mod tables;
mod utils;

use datagroup::MscDataGroup;
use derive_more::Debug;
use ensemble::CIF_COUNT_MODULO;
pub use ensemble::{
    Announcement, AnnouncementSupport, Ensemble, PacketInfo, ProgrammeType, ServiceComponent,
    Subchannel, Transport,
};
pub use ews::{Ews, EwsAlert, EwsPhase, EwsStage, GeoBounds, LocationCode};
use fic_stats::FicMonitor;
pub use following::{
    Bearer, Following, Frequency, FrequencyInfo, LinkageSet, LinkedService, ServiceEnsembles,
};
pub use frame::EdiTimestamp;
use frame::{DetiTag, Frame, Tag};
use log;
use msc::{AacpExctractor, FeedResult, SUPERFRAME_FRAMES};
use packet::PacketDecoder;
use serde::Serialize;
use spi::SpiDecoder;

use bus::{emit_event, DabEvent};

#[derive(Debug, Serialize)]
pub struct AacpFrame {
    pub scid: u8,
    pub data: Vec<u8>,
}

impl AacpFrame {
    pub fn from_bytes(scid: u8, data: Vec<u8>) -> Self {
        AacpFrame { scid, data }
    }
}

impl Drop for AacpFrame {
    fn drop(&mut self) {
        self.data.clear();
    }
}

#[derive(Debug)]
enum SubchannelDecoder {
    Audio(Box<AacpExctractor>),
    Packet(PacketChannel),
}

#[derive(Debug)]
struct PacketChannel {
    decoder: PacketDecoder,
    // SPI applications by packet address
    spi: Vec<(u16, SpiDecoder)>,
}

#[derive(Debug)]
pub struct DabSubchannel {
    scid: u8,
    transport: Transport,
    decoder: SubchannelDecoder,
}

impl DabSubchannel {
    fn new(scid: u8, transport: Transport, extract_pad: bool) -> Option<Self> {
        let decoder = match transport {
            Transport::StreamAudio => {
                let mut extractor = AacpExctractor::new(scid);
                extractor.extract_pad = extract_pad;
                SubchannelDecoder::Audio(Box::new(extractor))
            }
            Transport::PacketData => SubchannelDecoder::Packet(PacketChannel {
                decoder: PacketDecoder::new(),
                spi: Vec::new(),
            }),
            // stream mode data is not decoded
            Transport::StreamData => return None,
        };
        Some(DabSubchannel {
            scid,
            transport,
            decoder,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DabStats {
    pub rx_rate: usize,
    pub rx_bytes: u64,
    pub rx_frames: u64,
    /// FIBs received, including those with errors
    pub fibs: u64,
    /// FIBs discarded because of a CRC mismatch
    pub fib_errors: u64,
    /// timestamp of the latest frame
    pub timestamp: Option<EdiTimestamp>,
}

impl Default for DabStats {
    fn default() -> Self {
        Self::new()
    }
}

impl DabStats {
    pub fn new() -> Self {
        DabStats {
            rx_rate: 0,
            rx_bytes: 0,
            rx_frames: 0,
            fibs: 0,
            fib_errors: 0,
            timestamp: None,
        }
    }
    fn feed(&mut self, data: &[u8], deti: Option<&DetiTag>) {
        let bytes = data.len();

        self.rx_bytes += bytes as u64;
        self.rx_frames += 1;

        self.timestamp = deti.and_then(|tag| tag.timestamp);
        if let Some(tag) = deti {
            self.fibs += tag.fibs as u64;
            self.fib_errors += tag.fib_errors as u64;
        }

        emit_event(DabEvent::DabStatsUpdated(self.clone()));
    }
}

pub type EnsembleUpdateCallback = Box<dyn FnMut(&Ensemble) + Send>;

pub type AacpSegmentCallback = Box<dyn FnMut(&AacpFrame) + Send>;

#[derive(Debug)]
pub struct DabSource {
    ensemble: Ensemble,
    subchannels: Vec<DabSubchannel>,
    scid: u8,
    #[debug(skip)]
    on_ensemble_update: Option<EnsembleUpdateCallback>,
    #[debug(skip)]
    on_aac_segment: Option<AacpSegmentCallback>,
    stats: DabStats,
    last_cif_count: Option<u16>,
    fic_monitor: FicMonitor,
}

/// number of frames missing between two frame counts (DLFC)
fn missing_frames(last: u16, current: u16) -> usize {
    let modulo = CIF_COUNT_MODULO as usize;
    (current as usize + 2 * modulo - last as usize - 1) % modulo
}

impl DabSource {
    pub fn new(
        scid: Option<u8>,
        on_ensemble_update: Option<EnsembleUpdateCallback>,
        on_aac_segment: Option<AacpSegmentCallback>,
    ) -> Self {
        let stats = DabStats::new();
        DabSource {
            ensemble: Ensemble::new(),
            subchannels: Vec::new(),
            scid: scid.unwrap_or(0),
            on_ensemble_update,
            on_aac_segment,
            stats,
            last_cif_count: None,
            fic_monitor: FicMonitor::default(),
        }
    }

    pub async fn feed(&mut self, data: &[u8]) {
        let frame = Frame::from_bytes(data);

        let deti = frame.as_ref().ok().and_then(|frame| {
            frame.tags.iter().find_map(|tag| match tag {
                Tag::Deti(tag) => Some(tag),
                _ => None,
            })
        });
        self.stats.feed(data, deti);

        // without timing information nothing is known to be missing
        let cif_count = deti.map(|tag| tag.cif_count);
        let missing = match (self.last_cif_count, cif_count) {
            (Some(last), Some(current)) => missing_frames(last, current),
            _ => 0,
        };
        self.last_cif_count = cif_count.or(self.last_cif_count);
        if missing > 0 {
            log::warn!("DabSource: {missing} frames missing");
        }

        match frame {
            Ok(frame) => {
                for tag in &frame.tags {
                    match tag {
                        Tag::Deti(tag) => {
                            if self.ensemble.feed(tag).await {
                                if self.ensemble.take_replaced() {
                                    // decoders (PAD, MOT, SPI, audio format) of the old ensemble
                                    log::info!("DabSource: ensemble replaced");
                                    self.subchannels.clear();
                                    self.fic_monitor.clear();
                                }
                                self.remove_stale_subchannels();
                                if let Some(ref mut callback) = self.on_ensemble_update {
                                    callback(&self.ensemble);
                                }
                            }

                            if let Some(stats) = self.fic_monitor.feed(tag, missing) {
                                emit_event(DabEvent::FicStatsUpdated(stats));
                            }
                        }

                        // MSC sub-channel data
                        Tag::Est(tag) => {
                            let scid = tag.value[0] >> 2;

                            let slice_data = &tag.value[3..];
                            let slice_len = (tag.len / 8).saturating_sub(3).min(slice_data.len());
                            let slice_data = &slice_data[..slice_len];

                            let sc = match self.subchannels.iter_mut().find(|x| x.scid == scid) {
                                Some(sc) => sc,
                                None => {
                                    // wait until the FIC tells what the sub-channel carries
                                    let Some(sc) =
                                        self.ensemble.subchannel_transport(scid).and_then(|t| {
                                            DabSubchannel::new(scid, t, self.scid == scid)
                                        })
                                    else {
                                        continue;
                                    };
                                    self.subchannels.push(sc);
                                    self.subchannels.last_mut().unwrap()
                                }
                            };

                            match &mut sc.decoder {
                                SubchannelDecoder::Audio(extractor) => {
                                    // empty frames in place of the missing ones keep the
                                    // alignment: only the AUs in them are lost
                                    let empty = vec![0; slice_len];
                                    let fill = if missing < SUPERFRAME_FRAMES {
                                        missing
                                    } else {
                                        extractor.discard();
                                        0
                                    };
                                    let frames = std::iter::repeat_n(empty.as_slice(), fill)
                                        .chain([slice_data]);
                                    for data in frames {
                                        match extractor.feed(data, slice_len).await {
                                            Ok(FeedResult::Complete(r)) => {
                                                // "inject" audio format into ensemble
                                                if r.audio_format.is_some() {
                                                    self.ensemble.update_audio_format(
                                                        r.scid,
                                                        r.audio_format,
                                                    );
                                                }

                                                // audio frames
                                                for frame in r.frames {
                                                    let aac_frame =
                                                        AacpFrame::from_bytes(scid, frame);
                                                    if let Some(ref mut callback) =
                                                        self.on_aac_segment
                                                    {
                                                        callback(&aac_frame);
                                                    }
                                                }
                                            }
                                            Ok(FeedResult::Buffering) => {}
                                            Err(err) => {
                                                log::warn!("Error feeding frame: {}", err);
                                            }
                                        }
                                    }
                                }
                                SubchannelDecoder::Packet(channel) => {
                                    for (address, data) in channel.decoder.feed(slice_data) {
                                        let spi = match channel
                                            .spi
                                            .iter_mut()
                                            .find(|(a, _)| *a == address)
                                        {
                                            Some((_, spi)) => spi,
                                            None => {
                                                if !self.ensemble.is_spi_component(scid, address) {
                                                    continue;
                                                }
                                                log::info!(
                                                    "SPI: decoding sub-channel {} address {}",
                                                    scid,
                                                    address
                                                );
                                                channel.spi.push((
                                                    address,
                                                    SpiDecoder::new(scid, address),
                                                ));
                                                &mut channel.spi.last_mut().unwrap().1
                                            }
                                        };

                                        for event in spi.feed(&MscDataGroup::from_bytes(&data)) {
                                            emit_event(event.into());
                                        }
                                    }
                                }
                            }
                        }

                        // ignored tags
                        Tag::Ptr(_tag) => {}
                        Tag::Dmy(_tag) => {}

                        // unknown tags (at least to me...)
                        Tag::Fsst(_tag) => {}
                        Tag::Fptt(_tag) => {}
                        Tag::Fsid(_tag) => {} // unsupported tags
                                              /*
                                              tag => {
                                                  log::warn!("Unsupported tag: {:?}", tag);
                                              }
                                              */
                    }
                }
            }
            Err(err) => {
                log::warn!("Error decoding frame: {:?}", err);
            }
        }
    }

    // drop decoders of sub-channels that left the ensemble or now carry something else
    fn remove_stale_subchannels(&mut self) {
        let ensemble = &self.ensemble;

        self.subchannels.retain(|sc| {
            let keep = ensemble.subchannel_transport(sc.scid) == Some(sc.transport);
            if !keep {
                log::info!("DabSource: sub-channel {} removed", sc.scid);
            }
            keep
        });

        for sc in &mut self.subchannels {
            if let SubchannelDecoder::Packet(channel) = &mut sc.decoder {
                channel
                    .spi
                    .retain(|(address, _)| ensemble.is_spi_component(sc.scid, *address));
            }
        }
    }

    pub fn set_scid(&mut self, scid: u8) {
        self.scid = scid;
    }

    pub fn reset(&mut self) {
        log::info!("DabSource: reset");
        self.ensemble.reset();
        self.subchannels.clear();
        self.last_cif_count = None;
        self.fic_monitor.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::missing_frames;

    #[test]
    fn counts_missing_frames_across_the_overflow() {
        assert_eq!(missing_frames(7, 8), 0);
        assert_eq!(missing_frames(7, 10), 2);
        assert_eq!(missing_frames(4999, 0), 0);
        assert_eq!(missing_frames(4998, 1), 2);
        // repeated, or another source: not a gap that can be filled
        assert_eq!(missing_frames(7, 7), 4999);
    }
}
