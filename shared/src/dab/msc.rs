use super::bus::{emit_event, DabEvent};
use super::pad::PadDecoder;
use crate::utils;
use derive_more::Debug;
use log::{self};
use serde::Serialize;
use std::fmt;
use thiserror::Error;

const FPAD_LEN: usize = 2;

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
    #[error("Frame length mismatch: {l1} != {l2}")]
    FrameLengtMismatch { l1: usize, l2: usize },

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
            au_frames: Vec::new(),
            pad_decoder: PadDecoder::new(scid),
            pad_stats: PadStats::new(scid),
            extract_pad: false,
        }
    }
    pub async fn feed(&mut self, data: &[u8], f_len: usize) -> Result<FeedResult, FeedError> {
        self.au_frames.clear();

        if self.f_len != 0 {
            if self.f_len != f_len {
                return Err(FeedError::FrameLengtMismatch {
                    l1: f_len,
                    l2: self.f_len,
                });
            }
        } else {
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

            return Ok(FeedResult::Buffering);
        }

        if self.f_sync > 0 {
            self.f_sync = 0;
        }

        if self.audio_format.is_none() && self.sf_buff.len() >= 11 {
            match AudioFormat::from_bytes(&self.sf_buff, self.sf_len) {
                Ok(af) => {
                    self.audio_format = Some(af);
                }
                Err(err) => {
                    log::warn!("Format error - SCID: {} - {:?}", self.scid, err);
                }
            }
        }

        // bytes of this superframe attributed to audio / PAD - the rest is framing
        let mut accounted = 0;

        for i in 0..self.au_count {
            let start = self.au_start[i];
            let end = self.au_start[i + 1];

            if end > self.sf_len || end <= start + 2 {
                log::warn!("AU[{}]: invalid bounds {}..{}", i, start, end);
                continue;
            }

            // check if this is correct
            let au_data = &self.sf_buff[self.au_start[i]..self.au_start[i + 1]];
            let au_len = self.au_start[i + 1] - self.au_start[i];

            let au_crc_stored = ((au_data[au_len - 2] as u16) << 8) | au_data[au_len - 1] as u16;
            let au_crc_calced = utils::calc_crc16_ccitt(&au_data[0..au_len - 2]);

            if au_crc_stored != au_crc_calced {
                log::warn!("AD: AU CRC mismatch!");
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
    fn re_sync(&mut self) -> bool {
        let crc_stored = u16::from_be_bytes([self.sf_buff[0], self.sf_buff[1]]);
        let crc_calculated = utils::calc_crc_fire_code(&self.sf_buff[2..11]);

        if crc_stored != crc_calculated {
            return false;
        }

        // abort processing if no audio format is set
        if self.audio_format.is_none() {
            // log::debug!("AD: no audio format yet");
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
