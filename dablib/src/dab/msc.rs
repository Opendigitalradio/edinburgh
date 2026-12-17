use super::bus::{emit_event, DabEvent};
use super::pad::{PadDecoder, PadFaults};
use crate::utils;
use derive_more::Debug;
use log::{self};
use serde::Serialize;
use std::fmt;
use thiserror::Error;

const FPAD_LEN: usize = 2;
/// logical frames of a DAB+ super frame
pub(super) const SUPERFRAME_FRAMES: usize = 5;

#[derive(Debug, Error)]
pub enum FormatError {
    #[error("AU start values are zero")]
    StartValuesZero,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AudioFormat {
    pub sbr: bool,
    pub ps: bool,
    pub codec: String,
    pub samplerate: u8,
    pub bitrate: usize,
    pub au_count: usize,
    pub channels: u8,
    pub asc: Vec<u8>,
}

impl AudioFormat {
    pub fn from_bytes(sf: &[u8], sf_len: usize) -> Result<Self, FormatError> {
        if sf[3] == 0x00 && sf[4] == 0x00 {
            return Err(FormatError::StartValuesZero);
        }

        let h = sf[2];

        let dac_mode = (h & 0x40) != 0;
        let sbr = (h & 0x20) != 0;
        let ps = (h & 0x08) != 0;
        let channel_mode = (h & 0x10) != 0;

        let codec = match (sbr, ps) {
            (true, true) => "HE-AAC-v2",
            (true, false) => "HE-AAC",
            (false, _) => "AAC-LC",
        }
        .to_string();

        let samplerate = if dac_mode { 48 } else { 32 };
        let bitrate = sf_len / 120 * 8;

        let au_count = match (samplerate, sbr) {
            (48, true) => 3,
            (48, false) => 6,
            (_, true) => 2,
            (_, false) => 4,
        };

        let channels = if channel_mode || ps { 2 } else { 1 };

        // it would likely be better to actually "build" the ASC ;)
        let asc = match (samplerate, sbr, ps) {
            (48, false, false) => vec![0x11, 0x8C],
            (48, true, false) => vec![0x13, 0x14, 0x56, 0xe5, 0x98],
            (48, false, true) => vec![],
            (48, true, true) => vec![0x13, 0x0C, 0x56, 0xE5, 0x9D, 0x48, 0x80],
            (_, false, false) => vec![],
            // check if this is correct
            (_, true, false) => vec![0x14, 0x0C, 0x56, 0xE5, 0xAD, 0x48, 0x80],
            (_, false, true) => vec![],
            (_, true, true) => vec![0x14, 0x0C, 0x56, 0xE5, 0xAD, 0x48, 0x80],
        };

        Ok(Self {
            sbr,
            ps,
            codec,
            samplerate,
            bitrate,
            au_count,
            channels,
            //
            asc,
        })
    }
}

impl fmt::Display for AudioFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // channels: show "Stereo" or "Mono"
        let channels_str = match self.channels {
            2 => "S",
            1 => "M",
            _ => "-",
        };

        write!(
            f,
            "{:<10} {} kHz @ {} kbit/s {}",
            self.codec, self.samplerate, self.bitrate, channels_str
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AacpResult {
    pub scid: u8,
    pub audio_format: Option<AudioFormat>,
    #[debug("{}", frames.len())]
    pub frames: Vec<Vec<u8>>,
}

impl AacpResult {
    pub fn new(scid: u8, audio_format: Option<AudioFormat>, frames: Vec<Vec<u8>>) -> Self {
        Self {
            scid,
            audio_format,
            frames,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PadResult {
    pub fpad: Vec<u8>,
    #[debug("{} bytes", xpad.len())]
    pub xpad: Vec<u8>,
    // size of the data stream element carrying the PAD (header + PAD)
    pub element_len: usize,
}

impl PadResult {
    pub fn new(fpad: Vec<u8>, xpad: Vec<u8>, element_len: usize) -> Self {
        Self {
            fpad,
            xpad,
            element_len,
        }
    }
}

// superframes (5 x 24 ms) per PadStats event - about one per second
const PAD_STATS_SUPERFRAMES: u32 = 8;

/// how the capacity of a DAB+ sub-channel is used, in bytes over `duration_ms`.
/// the categories add up to `total` (the sub-channel bitrate).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PadStats {
    pub scid: u8,
    pub duration_ms: u32,
    pub total: usize,
    pub audio: usize,
    /// Reed-Solomon parity, superframe header, AU CRCs (and AUs with CRC errors)
    pub framing: usize,
    /// PAD data stream element header, F-PAD, X-PAD contents indicators
    pub pad_overhead: usize,
    pub dl: usize,
    pub mot: usize,
    pub other: usize,
    pub unused: usize,
    pub faults: PadFaults,
}

impl PadStats {
    fn new(scid: u8) -> Self {
        Self {
            scid,
            ..Default::default()
        }
    }
}

#[derive(Debug, Error)]
pub enum FeedError {
    #[error("Frame length invalid: {l}")]
    FrameLengtInvalid { l: usize },
}

#[derive(Debug)]
pub enum FeedResult {
    Complete(AacpResult),
    Buffering,
}

#[derive(Debug)]
pub struct AacpExctractor {
    scid: u8,
    f_len: usize,
    f_count: usize,
    f_sync: usize,
    sf_len: usize,
    sf_raw: Vec<u8>,
    sf_buff: Vec<u8>,
    au_count: usize,
    au_start: Vec<usize>,
    audio_format: Option<AudioFormat>,
    // format bits of the superframe header the audio format was detected from
    format_header: u8,
    // the current superframes have no usable format: logged once, not for each of them
    format_failed: bool,
    au_frames: Vec<Vec<u8>>,
    pad_decoder: PadDecoder,
    pad_stats: PadStats,
    pub extract_pad: bool,
}

impl AacpExctractor {
    pub fn new(scid: u8) -> Self {
        Self {
            scid,
            f_len: 0,
            f_count: 0,
            f_sync: 0,
            sf_len: 0,
            sf_raw: Vec::new(),
            sf_buff: Vec::new(),
            au_count: 0,
            au_start: vec![0; 7],
            audio_format: None,
            format_header: 0,
            format_failed: false,
            au_frames: Vec::new(),
            pad_decoder: PadDecoder::new(scid),
            pad_stats: PadStats::new(scid),
            extract_pad: false,
        }
    }
    pub async fn feed(&mut self, data: &[u8], f_len: usize) -> Result<FeedResult, FeedError> {
        self.au_frames.clear();

        // the sub-channel size changed (e.g. new bitrate): start over and detect the format again
        if self.f_len != 0 && self.f_len != f_len {
            log::info!(
                "AD: frame length changed {} -> {} - SCID: {}",
                self.f_len,
                f_len,
                self.scid
            );
            self.restart();
        }

        if self.f_len == 0 {
            if f_len < 10 {
                return Err(FeedError::FrameLengtInvalid { l: f_len });
            }

            if !(5 * f_len).is_multiple_of(120) {
                return Err(FeedError::FrameLengtInvalid { l: f_len });
            }

            self.f_len = f_len;
            self.sf_len = 5 * f_len;

            self.sf_raw.clear();
            self.sf_buff.clear();

            self.sf_raw.resize(self.sf_len, 0);
            self.sf_buff.resize(self.sf_len, 0);
        }

        if self.f_count == 5 {
            self.sf_raw.copy_within(self.f_len.., 0);
        } else {
            self.f_count += 1;
        }

        let start = (self.f_count - 1) * self.f_len;
        let end = start + self.f_len;
        self.sf_raw[start..end].copy_from_slice(&data[..self.f_len]);

        if self.f_count < 5 {
            return Ok(FeedResult::Buffering);
        }

        self.sf_buff.copy_from_slice(&self.sf_raw[0..self.sf_len]);

        if !self.re_sync() {
            self.au_count = 0;
            if self.f_sync == 0 {
                // log::debug!("SF sync START - SCID: {}", self.scid);
            }
            self.f_sync += 1;
            self.pad_decoder.lost();

            return Ok(FeedResult::Buffering);
        }

        if self.f_sync > 0 {
            self.f_sync = 0;
        }

        // audio format unknown
        if self.au_count == 0 {
            self.pad_decoder.lost();
        }

        // bytes of this superframe attributed to audio / PAD - the rest is framing
        let mut accounted = 0;

        for i in 0..self.au_count {
            let start = self.au_start[i];
            let end = self.au_start[i + 1];

            if end > self.sf_len || end <= start + 2 {
                log::warn!("AU[{}]: invalid bounds {}..{}", i, start, end);
                self.pad_decoder.lost();
                continue;
            }

            // check if this is correct
            let au_data = &self.sf_buff[self.au_start[i]..self.au_start[i + 1]];
            let au_len = self.au_start[i + 1] - self.au_start[i];

            let au_crc_stored = ((au_data[au_len - 2] as u16) << 8) | au_data[au_len - 1] as u16;
            let au_crc_calced = utils::calc_crc16_ccitt(&au_data[0..au_len - 2]);

            if au_crc_stored != au_crc_calced {
                log::warn!("AD: AU CRC mismatch!");
                self.pad_decoder.lost();
                continue;
            }

            // copy AU frames to buffer. do not forget to remove last two bytes (CRC)
            self.au_frames.push(au_data[..au_len - 2].to_vec());

            let au_body = au_len - 2;
            accounted += au_body;

            match Self::extract_pad(&au_data[..au_body]) {
                Some(pad) => {
                    let usage = self.pad_decoder.feed(&pad.fpad, &pad.xpad);
                    let stats = &mut self.pad_stats;
                    let pad_len = pad.fpad.len() + pad.xpad.len();
                    stats.audio += au_body - pad.element_len;
                    stats.pad_overhead += pad.element_len - pad_len + usage.overhead;
                    stats.dl += usage.dl;
                    stats.mot += usage.mot;
                    stats.other += usage.other;
                    stats.unused += usage.unused;
                    stats.faults += usage.faults;
                }
                None => self.pad_stats.audio += au_body,
            }
        }

        self.pad_stats.total += self.sf_len;
        self.pad_stats.framing += self.sf_len - accounted;
        self.pad_stats.duration_ms += 120;

        if self.pad_stats.duration_ms >= PAD_STATS_SUPERFRAMES * 120 {
            let stats = std::mem::replace(&mut self.pad_stats, PadStats::new(self.scid));
            emit_event(DabEvent::PadStatsUpdated(stats));
        }

        let result: AacpResult =
            AacpResult::new(self.scid, self.audio_format.clone(), self.au_frames.clone());

        emit_event(DabEvent::AacpFramesExtracted(result.clone()));

        self.f_count = 0;

        self.au_frames.clear();

        Ok(FeedResult::Complete(result))
    }
    // forget the stream layout - it is detected again from the next frames
    fn restart(&mut self) {
        self.f_len = 0;
        self.f_count = 0;
        self.f_sync = 0;
        self.sf_len = 0;
        self.au_count = 0;
        self.audio_format = None;
    }

    // (re-)detect the audio format from the superframe header. the header is protected by
    // the fire code, so a change of the format bits (DAC rate, SBR, channel mode, PS) means
    // the encoder configuration changed.
    /// Frames were lost, too many to replace them: look for the next super frame.
    pub(super) fn discard(&mut self) {
        self.f_count = 0;
        self.pad_decoder.lost();
    }

    fn update_audio_format(&mut self) {
        let header = self.sf_buff[2] & 0x78;

        if self.audio_format.is_some() && self.format_header == header {
            return;
        }

        match AudioFormat::from_bytes(&self.sf_buff, self.sf_len) {
            Ok(af) => {
                if self.audio_format.is_some() {
                    log::info!("AD: audio format changed - SCID: {} - {}", self.scid, af);
                }
                if self.format_failed {
                    log::info!(
                        "AD: audio format readable again - SCID: {} - {}",
                        self.scid,
                        af
                    );
                }
                self.format_failed = false;
                self.audio_format = Some(af);
                self.format_header = header;
            }
            Err(err) => {
                // we use debug here, it is not necessarily an error, just indicates the format could not be parsed
                if !self.format_failed {
                    log::debug!("Format error - SCID: {} - {:?}", self.scid, err);
                }
                self.format_failed = true;
                self.audio_format = None;
            }
        }
    }

    fn re_sync(&mut self) -> bool {
        let crc_stored = u16::from_be_bytes([self.sf_buff[0], self.sf_buff[1]]);
        let crc_calculated = utils::calc_crc_fire_code(&self.sf_buff[2..11]);

        if crc_stored != crc_calculated {
            return false;
        }

        self.update_audio_format();

        // no AUs to extract until the audio format is known
        if self.audio_format.is_none() {
            self.au_count = 0;
            return true;
        }

        // is this how it should be done??
        let sf_format = self.audio_format.as_ref().unwrap();

        // set / update values for current sub-frame
        self.au_count = sf_format.au_count;

        // check if this is correct
        self.au_start[0] = match (sf_format.samplerate, sf_format.sbr) {
            (48, true) => 6,
            (48, false) => 11,
            (_, true) => 5,
            (_, false) => 8,
        };

        self.au_start[self.au_count] = self.sf_len / 120 * 110;

        self.au_start[1] = ((self.sf_buff[3] as usize) << 4) | ((self.sf_buff[4] >> 4) as usize);

        if self.au_count >= 3 {
            self.au_start[2] =
                (((self.sf_buff[4] & 0x0F) as usize) << 8) | (self.sf_buff[5] as usize);
        }

        if self.au_count >= 4 {
            self.au_start[3] =
                ((self.sf_buff[6] as usize) << 4) | ((self.sf_buff[7] >> 4) as usize);
        }

        if self.au_count == 6 {
            self.au_start[4] =
                (((self.sf_buff[7] & 0x0F) as usize) << 8) | (self.sf_buff[8] as usize);
            self.au_start[5] =
                ((self.sf_buff[9] as usize) << 4) | ((self.sf_buff[10] >> 4) as usize);
        }

        for i in 0..self.au_count {
            if self.au_start[i] >= self.au_start[i + 1] {
                log::warn!("AD: AU start values are invalid!");
                return false;
            }
        }

        true
    }
    fn extract_pad(au_data: &[u8]) -> Option<PadResult> {
        if au_data.len() < 3 {
            return None;
        }

        if (au_data[0] >> 5) != 4 {
            // only process if AU Stream ID indicates DAB+ (0b100)
            return None;
        }

        let mut pad_start = 2;
        let mut pad_len = au_data[1] as usize;

        if pad_len == 255 {
            // actual length is 255 + next byte
            if au_data.len() < 4 {
                return None;
            }
            pad_len += au_data[2] as usize;
            pad_start += 1;
        }

        if pad_len < 2 || au_data.len() < pad_start + pad_len {
            return None;
        }

        let xpad_data = &au_data[pad_start..pad_start + pad_len - FPAD_LEN];
        let fpad_data = &au_data[pad_start + pad_len - FPAD_LEN..pad_start + pad_len];

        let pad = PadResult::new(fpad_data.to_vec(), xpad_data.to_vec(), pad_start + pad_len);

        Some(pad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::{calc_crc16_ccitt, calc_crc_fire_code};
    use futures::executor::block_on;

    // DAB+ superframe with `au_count` empty AUs (no PAD) and a valid header / AU CRCs
    fn superframe(f_len: usize, header: u8, au_count: usize, first_au: usize) -> Vec<u8> {
        let sf_len = 5 * f_len;
        let end = sf_len / 120 * 110;
        let au_len = (end - first_au) / au_count;
        let starts: Vec<usize> = (0..au_count)
            .map(|i| first_au + i * au_len)
            .chain([end])
            .collect();

        let mut sf = vec![0u8; sf_len];
        sf[2] = header;

        // AU start 1.. as 12 bit values from byte 3
        for (k, start) in starts[1..au_count].iter().enumerate() {
            for bit in 0..12 {
                if start & (1 << (11 - bit)) != 0 {
                    let pos = 24 + 12 * k + bit;
                    sf[pos / 8] |= 0x80 >> (pos % 8);
                }
            }
        }

        let crc = calc_crc_fire_code(&sf[2..11]);
        sf[0..2].copy_from_slice(&crc.to_be_bytes());

        for w in starts.windows(2) {
            let crc = calc_crc16_ccitt(&sf[w[0]..w[1] - 2]);
            sf[w[1] - 2..w[1]].copy_from_slice(&crc.to_be_bytes());
        }

        sf
    }

    // feed the 5 logical frames of a superframe, returns the last result
    fn feed(ex: &mut AacpExctractor, sf: &[u8]) -> Option<AacpResult> {
        let f_len = sf.len() / 5;
        let mut result = None;
        for frame in sf.chunks(f_len) {
            if let Ok(FeedResult::Complete(r)) = block_on(ex.feed(frame, f_len)) {
                result = Some(r);
            }
        }
        result
    }

    #[test]
    fn an_empty_frame_in_place_of_a_lost_one_only_costs_its_aus() {
        let mut ex = AacpExctractor::new(1);
        let mut sf = superframe(48, 0x60, 3, 6);
        // AUs with content, the second frame (48..96) has parts of two of them
        for (start, end) in [(6, 77), (77, 148), (148, 220)] {
            sf[start..end - 2].fill(1);
            let crc = calc_crc16_ccitt(&sf[start..end - 2]);
            sf[end - 2..end].copy_from_slice(&crc.to_be_bytes());
        }
        // the header checksum covers the start of the first AU
        let crc = calc_crc_fire_code(&sf[2..11]);
        sf[0..2].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(feed(&mut ex, &sf).unwrap().frames.len(), 3);

        let mut damaged = sf.clone();
        damaged[48..96].fill(0);
        assert_eq!(feed(&mut ex, &damaged).unwrap().frames.len(), 1);
        assert_eq!(feed(&mut ex, &sf).unwrap().frames.len(), 3);
    }

    // number of super frames completed by frames of 48 bytes
    fn complete(ex: &mut AacpExctractor, frames: &[u8]) -> usize {
        frames
            .chunks(48)
            .filter(|f| matches!(block_on(ex.feed(f, 48)), Ok(FeedResult::Complete(_))))
            .count()
    }

    #[test]
    fn decodes_the_next_super_frame_after_discard() {
        let mut ex = AacpExctractor::new(1);
        let sf = superframe(48, 0x60, 3, 6);

        // two frames, more than a super frame missing, the last two of another one
        assert_eq!(complete(&mut ex, &sf[..2 * 48]), 0);
        ex.discard();
        assert_eq!(complete(&mut ex, &sf[3 * 48..]), 0);
        assert_eq!(complete(&mut ex, &sf), 1);
    }

    #[test]
    fn redetects_format_on_bitrate_change() {
        let mut ex = AacpExctractor::new(1);

        // 48 kHz HE-AAC (3 AUs) @ 16 kbit/s
        let r = feed(&mut ex, &superframe(48, 0x60, 3, 6)).unwrap();
        let af = r.audio_format.unwrap();
        assert_eq!((af.codec.as_str(), af.bitrate), ("HE-AAC", 16));
        assert_eq!(r.frames.len(), 3);

        // 48 kHz AAC-LC (6 AUs) @ 48 kbit/s: larger sub-channel
        let r = feed(&mut ex, &superframe(144, 0x40, 6, 11)).unwrap();
        let af = r.audio_format.unwrap();
        assert_eq!((af.codec.as_str(), af.bitrate), ("AAC-LC", 48));
        assert_eq!(r.frames.len(), 6);
    }

    #[test]
    fn redetects_format_on_codec_change() {
        let mut ex = AacpExctractor::new(1);

        let r = feed(&mut ex, &superframe(72, 0x40, 6, 11)).unwrap();
        assert_eq!(r.audio_format.unwrap().codec, "AAC-LC");

        // same sub-channel size, encoder switched to HE-AAC v2
        let r = feed(&mut ex, &superframe(72, 0x68, 3, 6)).unwrap();
        let af = r.audio_format.unwrap();
        assert_eq!((af.codec.as_str(), af.au_count), ("HE-AAC-v2", 3));
        assert_eq!(r.frames.len(), 3);
    }

    #[test]
    fn recovers_from_superframes_without_a_format() {
        let mut ex = AacpExctractor::new(1);

        // AU start values are 0: nothing usable, also not on the following superframes
        let mut empty = vec![0u8; 5 * 72];
        empty[2] = 0x40;
        let crc = calc_crc_fire_code(&empty[2..11]);
        empty[0..2].copy_from_slice(&crc.to_be_bytes());
        for _ in 0..3 {
            feed(&mut ex, &empty);
            assert!(ex.format_failed && ex.audio_format.is_none());
        }

        let r = feed(&mut ex, &superframe(72, 0x40, 6, 11)).unwrap();
        assert_eq!(r.audio_format.unwrap().codec, "AAC-LC");
        assert!(!ex.format_failed);
    }
}
